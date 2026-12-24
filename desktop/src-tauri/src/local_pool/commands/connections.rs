use super::{
    apply_source_policies_if_running, core_error, queue_active_client_catalog_refresh,
    refresh_local_gateway_key_scope_if_running, restart_or_rollback,
};
use crate::local_pool::{
    error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult},
    models::ProviderSourceRecord,
    source_connection,
    state::DesktopState,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use tauri::State;
use uuid::Uuid;
use zenith_relay_core::providers::connectors::{AuthorizationMethod, desktop_authorizations};
use zenith_relay_core::{
    ApiModelPriceOverride, SourceProtocolBinding, SourceProviderStats, WireApi,
    discover_source_with_protocol_config, normalize_source_protocol_bindings,
};
#[cfg(test)]
use zenith_relay_core::{MessagesReasoningMode, SourceAdapter};

pub(crate) mod device;
pub(crate) mod edit;
pub(crate) mod github;
pub(crate) mod inspect;
pub(crate) mod openrouter;
pub(crate) mod partner;
mod support;
pub(crate) mod vertex;
use support::SourceEditEffects;
use support::default_weight;
use support::initialize_failed_source_catalog;
use support::normalize_pricing_identity;
use support::responses_wire_api;

type CommandResult<T> = std::result::Result<T, CommandError>;

#[tauri::command]
pub fn local_authorization_methods() -> Vec<AuthorizationMethod> {
    desktop_authorizations()
}

fn too_many_attempts() -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Conflict, "too many pending provider sign-ins")
}

fn require_sign_in(connector: zenith_relay_core::providers::keys::KeyConnector) -> LocalResult<()> {
    use zenith_relay_core::providers::{
        access::AuthSwitches, connectors::source_sign_in_connector,
    };
    if !AuthSwitches::desktop_sign_in(connector) || source_sign_in_connector(connector).is_none() {
        return Err(LocalPoolError::invalid_state("sign-in method disabled"));
    }
    Ok(())
}

/// Distinguishes an absent field from an explicit `null`.
fn nullable_field<'de, D>(deserializer: D) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSourceInput {
    name: String,
    #[serde(default)]
    key_access: Option<zenith_relay_core::providers::keys::KeyAccess>,
    #[serde(default)]
    purchase_cost_micro_usd: Option<u64>,
    base_url: String,
    api_key: String,
    #[serde(default)]
    proxy_id: Option<String>,
    #[serde(default)]
    pricing_provider: Option<String>,
    #[serde(default)]
    official_provider_family: Option<String>,
    #[serde(default = "responses_wire_api")]
    wire_api: WireApi,
    #[serde(default)]
    protocol_bindings: Vec<SourceProtocolBinding>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    draining: bool,
    #[serde(default)]
    allowed_models: Vec<String>,
    #[serde(default)]
    excluded_models: Vec<String>,
    #[serde(default)]
    priority: i32,
    #[serde(default = "default_weight")]
    weight: u32,
    #[serde(default)]
    recovery_delay_seconds: u64,
    #[serde(default)]
    model_price_overrides: BTreeMap<String, ApiModelPriceOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSourceInput {
    source_id: String,
    name: String,
    base_url: String,
    /// Absent keeps the current proxy, `null` removes it, a string selects one.
    #[serde(default, deserialize_with = "nullable_field")]
    proxy_id: Option<Option<String>>,
    #[serde(default)]
    pricing_provider: Option<String>,
    #[serde(default)]
    official_provider_family: Option<String>,
    wire_api: WireApi,
    #[serde(default)]
    protocol_bindings: Option<Vec<SourceProtocolBinding>>,
    /// Absent preserves existing choices; an empty map returns all groups to Auto.
    #[serde(default)]
    group_protocol_overrides: Option<BTreeMap<String, WireApi>>,
    models: Vec<String>,
    #[serde(default)]
    draining: bool,
    #[serde(default)]
    allowed_models: Vec<String>,
    #[serde(default)]
    excluded_models: Vec<String>,
    priority: i32,
    #[serde(default)]
    source_priorities: BTreeMap<String, i32>,
    weight: u32,
    #[serde(default)]
    recovery_delay_seconds: u64,
    #[serde(default)]
    model_price_overrides: Option<BTreeMap<String, ApiModelPriceOverride>>,
}
#[cfg(test)]
mod tests;
