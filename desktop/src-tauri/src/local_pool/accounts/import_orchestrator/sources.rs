mod identity;
mod targets;

#[cfg(test)]
mod tests;

use super::{ImportItemError, ItemResult};
use crate::local_pool::{
    error::ErrorCode,
    models::ProviderSourceRecord,
    source_connection::{self, SourceKeyChange, SourceKeyError},
    state::DesktopState,
};
use identity::{SourceIdentity, imported_source_wire_api};
use targets::{SourceImportTargets, source_store_unavailable};
use uuid::Uuid;
use zenith_relay_core::accounts::ParsedImportItem;
use zenith_relay_core::discover_source_with_protocol_config;
use zenith_relay_core::error_codes;

/// Each stage indexes URLs and key fingerprints under the setup guard.
/// Read the matched record when saving instead of retaining its snapshot.
pub(in crate::local_pool::accounts) struct SourceImportBatch<'a> {
    state: &'a DesktopState,
    targets: Option<ItemResult<SourceImportTargets>>,
}

impl<'a> SourceImportBatch<'a> {
    pub(in crate::local_pool::accounts) fn new(state: &'a DesktopState) -> Self {
        Self {
            state,
            targets: None,
        }
    }

    fn targets(&mut self) -> ItemResult<&mut SourceImportTargets> {
        let state = self.state;
        self.targets
            .get_or_insert_with(|| SourceImportTargets::load(state))
            .as_mut()
            .map_err(|error| error.clone())
    }

    pub(super) fn is_existing(&mut self, item: &ParsedImportItem) -> ItemResult<bool> {
        let Ok((identity, _)) = SourceIdentity::from_import(item) else {
            return Ok(false);
        };
        Ok(self.targets()?.find(&identity)?.is_some())
    }
}

pub(in crate::local_pool::accounts) async fn import_source_item(
    batch: &mut SourceImportBatch<'_>,
    import_item: ParsedImportItem,
    add_to_pool: bool,
    discover_models: bool,
    configured_models: &[String],
) -> ItemResult<ProviderSourceRecord> {
    crate::diagnostics::breadcrumb("source-import", "item_started", &[]);
    let (identity, api_key) = SourceIdentity::from_import(&import_item)?;
    let state = batch.state;
    let targets = batch.targets()?;
    let existing = targets
        .find(&identity)?
        .map(|id| {
            state
                .store()
                .map_err(|_| source_store_unavailable())?
                .source(id)
                .cloned()
                .ok_or_else(|| ImportItemError::recovery("saved source changed during import"))
        })
        .transpose()?;
    let base_url = identity.base_url.clone();
    if existing
        .as_ref()
        .is_some_and(ProviderSourceRecord::expiring_grant)
    {
        return Err(ImportItemError::new(
            error_codes::SOURCE_INVALID,
            "a device grant cannot be replaced by import",
        ));
    }
    if existing
        .as_ref()
        .is_some_and(|saved| saved.key_access.is_some() && saved.base_url != base_url)
    {
        return Err(ImportItemError::new(
            error_codes::SOURCE_BASE_URL_INVALID,
            "a bound credential cannot change its endpoint",
        ));
    }
    let wire_api = imported_source_wire_api(&import_item, existing.as_ref())?;
    let mut source = match existing {
        Some(existing) => ProviderSourceRecord {
            base_url,
            wire_api,
            ..existing
        },
        None => ProviderSourceRecord {
            priority: import_item.priority.unwrap_or_default(),
            ..ProviderSourceRecord::new(
                format!("source_{}", Uuid::new_v4().simple()),
                import_item.label.trim().to_string(),
                base_url,
                wire_api,
            )
        },
    };
    let discover_models =
        discover_models || (source.models.is_empty() && configured_models.is_empty());
    // A live read merges against the saved catalog, not the import's model list.
    if !discover_models && !configured_models.is_empty() {
        source.models = configured_models.to_vec();
    }
    let proxy_url = source_connection::proxy_url(source.proxy_id.as_deref()).map_err(|_| {
        ImportItemError::new(error_codes::SOURCE_INVALID, "source proxy is not available")
    })?;
    let runtime_source = source.to_provider_source(api_key.to_string(), proxy_url);
    source_connection::validate_key_access(&source, &runtime_source.api_key).map_err(|_| {
        ImportItemError::new(
            error_codes::SOURCE_INVALID,
            "incompatible source credential",
        )
    })?;
    source_connection::validate_connection(state, &runtime_source).map_err(|error| {
        if error.code == ErrorCode::Conflict {
            ImportItemError::new(error_codes::SOURCE_BASE_URL_INVALID, &error.message)
        } else {
            ImportItemError::new(error_codes::SOURCE_INVALID, "imported source is invalid")
        }
    })?;
    let result = if discover_models {
        let discovery = discover_source_with_protocol_config(
            &runtime_source,
            &source.protocol_bindings,
            &source.protocol_config,
        )
        .await
        .map_err(|_| {
            ImportItemError::new(
                error_codes::SOURCE_MODEL_DISCOVERY_FAILED,
                "source model discovery failed",
            )
        })?;
        source.apply_discovered_catalog(&discovery).map(drop)
    } else {
        source.normalize_and_validate_catalog()
    };
    result.map_err(|_| {
        ImportItemError::new(
            error_codes::SOURCE_PROTOCOL_INVALID,
            "imported source protocol binding is invalid",
        )
    })?;
    let resolved = (source.base_url != identity.base_url)
        .then(|| identity.with_base_url(&source.base_url))
        .transpose()?;
    if let Some(resolved) = &resolved
        && targets.find(resolved)?.is_some_and(|id| id != source.id)
    {
        return Err(ImportItemError::new(
            error_codes::DUPLICATE_ITEM,
            "source already exists at the resolved API URL",
        ));
    }
    source.in_pool |= add_to_pool;
    if let Err(error) =
        source_connection::save_source_key(state, &source, api_key, SourceKeyChange::Import).await
    {
        batch.targets = None;
        return Err(source_key_import_error(error));
    }
    targets.record_save(identity, resolved, source.id.clone());
    crate::diagnostics::breadcrumb("source-import", "item_completed", &[]);
    Ok(source)
}

fn source_key_import_error(error: SourceKeyError) -> ImportItemError {
    let (error, code, message) = match error {
        SourceKeyError::Secret(error) => (
            error,
            error_codes::SOURCE_SECRET_STORE_FAILED,
            "could not save source credentials",
        ),
        SourceKeyError::Store(error) => (
            error,
            error_codes::SOURCE_STORE_FAILED,
            "could not save source record",
        ),
        SourceKeyError::Gateway(error) => (
            error,
            error_codes::GATEWAY_SYNC_FAILED,
            "failed to apply source to the local gateway",
        ),
    };
    if error.code == ErrorCode::RecoveryRequired {
        ImportItemError::recovery("source import requires recovery")
    } else {
        ImportItemError::new(code, message)
    }
}
