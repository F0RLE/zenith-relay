use super::*;
use zenith_relay_core::{PoolParticipant, SourceTransportRecord};

/// Keeps an API source editable after an automatic catalog request fails.
/// Its routes remain configured, but are intentionally model-less until a
/// later successful refresh confirms upstream capabilities.
pub(super) fn empty_source_discovery(
    source: &ProviderSource,
    protocol_bindings: &[SourceProtocolBinding],
) -> LocalResult<SourceDiscovery> {
    let protocol_bindings = normalize_source_protocol_bindings(
        protocol_bindings
            .iter()
            .cloned()
            .map(|mut binding| {
                binding.model_ids.clear();
                binding
            })
            .collect(),
        source.wire_api,
        &[],
    )
    .map_err(LocalPoolError::invalid_state)?;
    Ok(SourceDiscovery {
        models: Vec::new(),
        protocol_bindings,
        resolved_base_url: None,
        detected_model_prices: BTreeMap::new(),
        capabilities: Vec::new(),
        ..Default::default()
    })
}

pub(super) struct SourceEditEffects {
    pub(super) transport_changed: bool,
    pub(super) fence_dispatch: bool,
    pub(super) catalog_visibility_changed: bool,
}

impl SourceEditEffects {
    pub(super) fn between(previous: &ProviderSourceRecord, updated: &ProviderSourceRecord) -> Self {
        let transport_changed = previous.transport_identity() != updated.transport_identity();
        let before_access = previous.pool_access();
        let after_access = updated.pool_access();
        Self {
            transport_changed,
            fence_dispatch: transport_changed
                || zenith_relay_core::pool_dispatch_permission_changed(before_access, after_access),
            catalog_visibility_changed: zenith_relay_core::pool_catalog_visibility_changed(
                before_access,
                after_access,
            ),
        }
    }
}

pub(super) fn responses_wire_api() -> WireApi {
    WireApi::Responses
}

pub(super) fn default_weight() -> u32 {
    1
}

pub(super) fn normalize_pricing_identity(
    pricing_identity: Option<String>,
) -> LocalResult<Option<String>> {
    zenith_relay_core::normalize_pricing_identity(pricing_identity).map_err(|_| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "pricing identity contains unsupported characters",
        )
    })
}
