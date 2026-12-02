use super::secret_store::cleanup_created_secret;
use crate::launcher::settings::Application;
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::{BindScope, LocalGatewayKeyRecord, ProviderSourceRecord},
    state::DesktopState,
    store::secret_store,
};
use chrono::Utc;
use std::collections::BTreeSet;
use uuid::Uuid;

const SYSTEM_GATEWAY_KEY_LABEL: &str = "ChatGPT pool";
pub(in crate::local_pool) const SYSTEM_GATEWAY_KEY_ID: &str = "key_system";
pub(in crate::local_pool) const LAN_GATEWAY_KEY_ID: &str = "key_lan";

#[derive(Clone, Copy)]
pub(in crate::local_pool) enum ManagedGatewayKey {
    Pool,
    Lan,
    Application(Application),
}

pub(in crate::local_pool) struct LoadedGatewayKey {
    pub record: LocalGatewayKeyRecord,
    pub secret: String,
}

impl ManagedGatewayKey {
    pub(in crate::local_pool) fn for_bind_scope(scope: BindScope) -> impl Iterator<Item = Self> {
        std::iter::once(Self::Pool)
            .chain((scope == BindScope::Lan).then_some(Self::Lan))
            .chain(Application::ALL.into_iter().map(Self::Application))
    }

    fn id_and_label(self) -> (&'static str, &'static str) {
        match self {
            Self::Pool => (SYSTEM_GATEWAY_KEY_ID, SYSTEM_GATEWAY_KEY_LABEL),
            Self::Lan => (LAN_GATEWAY_KEY_ID, "LAN pool"),
            Self::Application(app) => (app.pool_key_id(), app.pool_key_label()),
        }
    }

    pub(in crate::local_pool) fn record(
        self,
        keys: &[LocalGatewayKeyRecord],
    ) -> Option<&LocalGatewayKeyRecord> {
        if matches!(self, Self::Pool) {
            return canonical_system_gateway_key(keys);
        }
        let (id, _) = self.id_and_label();
        keys.iter().find(|key| key.id == id)
    }

    pub(in crate::local_pool) fn ensure(
        self,
        state: &DesktopState,
    ) -> LocalResult<LoadedGatewayKey> {
        let existing = self.record(state.store()?.keys()).cloned();
        if let Some(mut record) = existing {
            if matches!(self, Self::Pool) && normalize_system_gateway_key(&mut record) {
                state.store()?.upsert_key(record.clone())?;
            }
            let secret = ensure_local_gateway_key_secret(&record)?;
            return Ok(LoadedGatewayKey { record, secret });
        }
        let (id, label) = self.id_and_label();
        let record = LocalGatewayKeyRecord {
            id: id.into(),
            secret_ref: system_gateway_secret_ref(id),
            label: label.into(),
            enabled: true,
            system: true,
            created_at: Utc::now().to_rfc3339(),
            last_used_at: None,
        };
        let (secret, created) = load_or_create_gateway_secret(&record.secret_ref)?;
        if let Err(error) = state
            .store()
            .and_then(|mut store| store.upsert_key(record.clone()))
        {
            if created {
                cleanup_created_secret(&record.secret_ref, &error)?;
            }
            return Err(error);
        }
        Ok(LoadedGatewayKey { record, secret })
    }
}

fn is_separate_gateway_key(id: &str) -> bool {
    id == LAN_GATEWAY_KEY_ID
        || Application::ALL
            .iter()
            .any(|application| application.pool_key_id() == id)
}

pub(in crate::local_pool) fn new_local_gateway_api_key() -> String {
    format!("zlr_{}", Uuid::new_v4().simple())
}

pub(in crate::local_pool) fn ensure_local_gateway_key_secret(
    key: &LocalGatewayKeyRecord,
) -> LocalResult<String> {
    load_or_create_gateway_secret(&key.secret_ref).map(|(secret, _)| secret)
}

fn load_or_create_gateway_secret(secret_ref: &str) -> LocalResult<(String, bool)> {
    if let Some(secret) = secret_store::load(secret_ref)? {
        return Ok((secret, false));
    }
    let secret = new_local_gateway_api_key();
    secret_store::save(secret_ref, &secret)?;
    Ok((secret, true))
}

fn canonical_system_gateway_key(keys: &[LocalGatewayKeyRecord]) -> Option<&LocalGatewayKeyRecord> {
    keys.iter()
        .find(|key| key.id == SYSTEM_GATEWAY_KEY_ID)
        .or_else(|| {
            keys.iter()
                .find(|key| key.system && !is_separate_gateway_key(&key.id))
        })
}

fn normalize_system_gateway_key(key: &mut LocalGatewayKeyRecord) -> bool {
    if key.enabled && key.system && key.label == SYSTEM_GATEWAY_KEY_LABEL {
        return false;
    }
    key.enabled = true;
    key.system = true;
    key.label = SYSTEM_GATEWAY_KEY_LABEL.into();
    true
}

fn system_gateway_secret_ref(system_key_id: &str) -> String {
    #[cfg(test)]
    {
        format!("key:{system_key_id}:test_{}", Uuid::new_v4().simple())
    }
    #[cfg(not(test))]
    {
        format!("key:{system_key_id}")
    }
}

pub(crate) fn retire_user_gateway_keys(state: &DesktopState) -> LocalResult<()> {
    let (sources, all_keys) = {
        let store = state.store()?;
        (store.sources().to_vec(), store.keys().to_vec())
    };
    let canonical_id = canonical_system_gateway_key(&all_keys).map(|key| key.id.as_str());
    let (mut retained, retired): (Vec<_>, Vec<_>) = all_keys
        .iter()
        .cloned()
        .partition(|key| canonical_id == Some(key.id.as_str()) || is_separate_gateway_key(&key.id));
    let needs_normalization = retained
        .iter_mut()
        .find(|key| canonical_id == Some(key.id.as_str()))
        .is_some_and(normalize_system_gateway_key);
    if retired.is_empty() && !needs_normalization {
        return Ok(());
    }
    let retained_refs = retained.iter().map(|key| key.secret_ref.as_str()).collect();
    let retired_secrets = load_retired_gateway_secrets(&retired, &retained_refs)?;
    state.store()?.replace_records(sources.clone(), retained)?;

    let mut attempted_refs = Vec::new();
    for (secret_ref, _) in &retired_secrets {
        attempted_refs.push(secret_ref.clone());
        if let Err(error) = secret_store::delete(secret_ref) {
            return Err(rollback_gateway_key_cleanup(
                state,
                sources,
                all_keys,
                &retired_secrets,
                &attempted_refs,
                error,
            ));
        }
    }
    Ok(())
}

fn load_retired_gateway_secrets(
    retired: &[LocalGatewayKeyRecord],
    retained_secret_refs: &BTreeSet<&str>,
) -> LocalResult<Vec<(String, Option<String>)>> {
    let mut secret_refs = BTreeSet::new();
    let mut secrets = Vec::new();
    for key in retired {
        if retained_secret_refs.contains(key.secret_ref.as_str())
            || !secret_refs.insert(key.secret_ref.clone())
        {
            continue;
        }
        secrets.push((key.secret_ref.clone(), secret_store::load(&key.secret_ref)?));
    }
    Ok(secrets)
}

fn rollback_gateway_key_cleanup(
    state: &DesktopState,
    sources: Vec<ProviderSourceRecord>,
    old_keys: Vec<LocalGatewayKeyRecord>,
    retired_secrets: &[(String, Option<String>)],
    attempted_refs: &[String],
    cause: LocalPoolError,
) -> LocalPoolError {
    let mut failures = Vec::new();
    let records_result = match state.store() {
        Ok(mut store) => store.replace_records(sources, old_keys),
        Err(error) => Err(error),
    };
    if let Err(error) = records_result {
        failures.push(format!("state restore failed: {error}"));
    }
    for (secret_ref, secret) in retired_secrets {
        if !attempted_refs
            .iter()
            .any(|attempted_secret_ref| attempted_secret_ref == secret_ref)
        {
            continue;
        }
        if let Some(secret) = secret
            && let Err(error) = secret_store::save(secret_ref, secret)
        {
            failures.push(format!("secret restore failed: {error}"));
        }
    }
    if failures.is_empty() {
        cause
    } else {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "{}; legacy gateway credential cleanup rollback failed: {}",
                cause.message,
                failures.join("; ")
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_pool_key_never_repurposes_lan_or_application_keys() {
        let key = |id: &str, system| LocalGatewayKeyRecord {
            id: id.into(),
            label: "Previous label".into(),
            enabled: false,
            system,
            secret_ref: format!("test:{id}"),
            created_at: String::new(),
            last_used_at: None,
        };
        let mut keys = vec![key(LAN_GATEWAY_KEY_ID, true)];
        keys.extend(Application::ALL.map(|app| key(app.pool_key_id(), true)));
        assert!(canonical_system_gateway_key(&keys).is_none());

        let legacy = key("legacy-system", true);
        keys.push(legacy.clone());
        assert_eq!(canonical_system_gateway_key(&keys), Some(&legacy));

        keys.push(key(SYSTEM_GATEWAY_KEY_ID, false));
        let mut selected = canonical_system_gateway_key(&keys).unwrap().clone();
        assert_eq!(selected.id, SYSTEM_GATEWAY_KEY_ID);
        assert!(normalize_system_gateway_key(&mut selected));
        assert!(!normalize_system_gateway_key(&mut selected));
        assert_eq!(selected.secret_ref, keys.last().unwrap().secret_ref);
    }
}
