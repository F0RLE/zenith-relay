use super::{apply_source_preset_policy, snapshot::LocalPresetSnapshot};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
    source_connection,
};
use sha2::{Digest, Sha256};
use zenith_relay_core::{
    merge_configuration_preset_settings, normalize_configuration_preset,
    protocol::{
        AccountPresetRule, CONFIGURATION_PRESET_FORMAT, CONFIGURATION_PRESET_SCHEMA_VERSION,
        ConfigurationPreset, ConfigurationPresetChange, SourcePresetRule,
    },
    validate_resolved_configuration_preset_members,
};

pub(super) struct PreparedLocalPreset {
    pub(super) resolved: ConfigurationPreset,
    pub(super) target: ConfigurationPreset,
}

impl PreparedLocalPreset {
    pub(super) fn validate_sources(
        &self,
        snapshot: &LocalPresetSnapshot,
        applying_changes: bool,
    ) -> Result<()> {
        let requested = &self.resolved.settings.sources;
        for (source, current) in snapshot
            .sources
            .iter()
            .zip(&snapshot.preset.settings.sources)
        {
            let rule = requested
                .binary_search_by(|rule| rule.id.cmp(&current.id))
                .ok()
                .map(|index| &requested[index]);
            if rule.is_none() && !applying_changes {
                continue;
            }
            source_connection::validate_policy(&source.record)?;
            if applying_changes && let Some(rule) = rule.filter(|rule| *rule != current) {
                let mut target = source.record.clone();
                apply_source_preset_policy(&mut target, rule);
                source_connection::validate_policy(&target)?;
            }
            // Preset rules never change a source's transport identity or secret.
            let transport = source.record.to_provider_source(
                source_connection::load_api_key(&source.record)?,
                source.proxy_url.clone(),
            );
            source_connection::validate_transport(&transport, &snapshot.gateway_base_url)?;
        }
        Ok(())
    }
}

pub(super) fn local_preset_revision(preset: &ConfigurationPreset) -> Result<String> {
    let bytes = serde_json::to_vec(preset).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            format!("configuration preset could not be serialized: {error}"),
        )
    })?;
    Ok(format!("cfg_local_{}", hex::encode(Sha256::digest(bytes))))
}

pub(super) fn local_configuration_diff(
    before: &ConfigurationPreset,
    after: &ConfigurationPreset,
) -> Result<Vec<ConfigurationPresetChange>> {
    let before = serde_json::to_value(before).map_err(LocalPoolError::invalid_state)?;
    let after = serde_json::to_value(after).map_err(LocalPoolError::invalid_state)?;
    let mut changes = Vec::new();
    diff_json("".into(), &before, &after, &mut changes);
    Ok(changes)
}

pub(super) fn prepare_local_configuration_preset(
    snapshot: &LocalPresetSnapshot,
    preset: ConfigurationPreset,
) -> Result<PreparedLocalPreset> {
    let existing = &snapshot.preset.settings;
    let mut resolved =
        normalize_configuration_preset(preset).map_err(LocalPoolError::invalid_state)?;
    resolve_local_preset_references(snapshot, &mut resolved)?;
    resolved.schema_version = CONFIGURATION_PRESET_SCHEMA_VERSION;
    resolved = normalize_configuration_preset(resolved).map_err(LocalPoolError::invalid_state)?;
    if resolved.settings.quota.common_proxy_id != existing.quota.common_proxy_id {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "configuration preset references a different common proxy",
        ));
    }
    let target = ConfigurationPreset {
        format: CONFIGURATION_PRESET_FORMAT.to_string(),
        schema_version: CONFIGURATION_PRESET_SCHEMA_VERSION,
        settings: merge_configuration_preset_settings(existing, &resolved.settings)
            .map_err(|message| LocalPoolError::new(ErrorCode::NotFound, message))?,
    };
    Ok(PreparedLocalPreset { resolved, target })
}

fn resolve_local_preset_references(
    snapshot: &LocalPresetSnapshot,
    preset: &mut ConfigurationPreset,
) -> Result<()> {
    let settings = &mut preset.settings;
    let existing = &snapshot.preset.settings;
    let mut member_ids = std::collections::BTreeMap::new();
    for rule in &mut settings.sources {
        let (index, current) =
            resolve_local_source_reference(&existing.sources, rule).ok_or_else(|| {
                LocalPoolError::new(
                    ErrorCode::NotFound,
                    format!(
                        "referenced source {} does not exist or is ambiguous",
                        rule.name
                    ),
                )
            })?;
        validate_source_proxy_reference(
            rule,
            &snapshot.sources[index].record,
            current,
            preset.schema_version,
        )?;
        rule.proxy_id.clone_from(&current.proxy_id);
        member_ids.insert(
            (zenith_relay_core::PoolMemberKind::Source, rule.id.clone()),
            current.id.clone(),
        );
        rule.apply_resolved_identity(
            &current.id,
            &current.name,
            &current.base_url,
            current.wire_api,
        );
    }

    for rule in &mut settings.accounts {
        let (index, current) = resolve_local_account_reference(&existing.accounts, rule)
            .ok_or_else(|| {
                LocalPoolError::new(
                    ErrorCode::NotFound,
                    format!(
                        "referenced account {} does not exist or is ambiguous",
                        rule.identity_hint
                    ),
                )
            })?;
        if rule.in_pool {
            snapshot.account_admission[index].clone()?;
        }
        if rule.proxy_id != current.proxy_id
            || rule.bypass_common_proxy != current.bypass_common_proxy
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "configuration preset references a different account proxy",
            ));
        }
        member_ids.insert(
            (zenith_relay_core::PoolMemberKind::Account, rule.id.clone()),
            current.id.clone(),
        );
        rule.id.clone_from(&current.id);
        rule.identity_hint.clone_from(&current.identity_hint);
    }
    if let Some(policy) = &mut settings.routing.pool_routing {
        policy
            .remap_member_ids(&member_ids)
            .map_err(LocalPoolError::invalid_state)?;
    }
    validate_resolved_configuration_preset_members(settings).map_err(LocalPoolError::invalid_state)
}

fn validate_source_proxy_reference(
    requested: &SourcePresetRule,
    source: &ProviderSourceRecord,
    current: &SourcePresetRule,
    schema_version: u16,
) -> Result<()> {
    let same_legacy_binding = schema_version < 7
        && requested.proxy_id.is_some()
        && requested.id == source.id
        && requested.proxy_id == source.proxy_id;
    if requested.proxy_id == current.proxy_id || same_legacy_binding {
        Ok(())
    } else {
        Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "configuration preset references a different source proxy",
        ))
    }
}

fn resolve_local_source_reference<'a>(
    sources: &'a [SourcePresetRule],
    rule: &SourcePresetRule,
) -> Option<(usize, &'a SourcePresetRule)> {
    let matches_endpoint = || {
        sources.iter().enumerate().filter(|(_, source)| {
            source.wire_api == rule.wire_api && source.base_url == rule.base_url
        })
    };
    matches_endpoint()
        .find(|(_, source)| source.id == rule.id)
        .or_else(|| unique_match(matches_endpoint()))
        .or_else(|| unique_match(matches_endpoint().filter(|(_, source)| source.name == rule.name)))
}

fn resolve_local_account_reference<'a>(
    accounts: &'a [AccountPresetRule],
    rule: &AccountPresetRule,
) -> Option<(usize, &'a AccountPresetRule)> {
    let matches_identity = || {
        accounts
            .iter()
            .enumerate()
            .filter(|(_, account)| account.identity_hint == rule.identity_hint)
    };
    matches_identity()
        .find(|(_, account)| account.id == rule.id)
        .or_else(|| unique_match(matches_identity()))
}

fn unique_match<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn diff_json(
    path: String,
    before: &serde_json::Value,
    after: &serde_json::Value,
    changes: &mut Vec<ConfigurationPresetChange>,
) {
    match (before, after) {
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            let keys = left
                .keys()
                .chain(right.keys())
                .collect::<std::collections::BTreeSet<_>>();
            for key in keys {
                let child = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                match (left.get(key), right.get(key)) {
                    (Some(before), Some(after)) => diff_json(child, before, after, changes),
                    (before, after) => changes.push(ConfigurationPresetChange {
                        path: child,
                        before: before.cloned().unwrap_or(serde_json::Value::Null),
                        after: after.cloned().unwrap_or(serde_json::Value::Null),
                    }),
                }
            }
        }
        _ if before != after => changes.push(ConfigurationPresetChange {
            path: if path.is_empty() { "/".into() } else { path },
            before: before.clone(),
            after: after.clone(),
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_proxy_references_match_credentials_not_foreign_pool_ids() {
        let mut source = crate::local_pool::models::synthetic_responses_source();
        source.proxy_id = Some("proxy_local".into());
        let reference = |password| {
            zenith_relay_core::proxy_reference_id(&format!(
                "http://fixture:{password}@proxy.test:8100"
            ))
            .unwrap()
        };
        let current: SourcePresetRule = serde_json::from_value(serde_json::json!({
            "id": source.id, "name": source.name, "baseUrl": source.base_url, "wireApi": "responses",
            "enabled":true, "inPool":false, "allowedModels":[], "excludedModels":[], "priority":0,
            "weight":1, "proxyId":reference("one")
        })).unwrap();
        let mut requested = current.clone();
        requested.id = "source_elsewhere".into();
        assert!(validate_source_proxy_reference(&requested, &source, &current, 7).is_ok());
        for incompatible in [None, source.proxy_id.clone(), Some(reference("two"))] {
            requested.proxy_id = incompatible;
            assert!(validate_source_proxy_reference(&requested, &source, &current, 7).is_err());
        }
        requested.proxy_id.clone_from(&source.proxy_id);
        assert!(validate_source_proxy_reference(&requested, &source, &current, 6).is_err());
        requested.id.clone_from(&source.id);
        assert!(validate_source_proxy_reference(&requested, &source, &current, 6).is_ok());
    }
}
