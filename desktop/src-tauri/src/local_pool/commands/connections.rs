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
use chrono::Utc;
use serde::Deserialize;
use std::collections::BTreeMap;
use tauri::State;
use uuid::Uuid;
use zenith_relay_core::{
    ApiModelPriceOverride, ProviderSource, SourceDiscovery, SourceProtocolBinding,
    SourceProtocolConfig, SourceProviderStats, WireApi, discover_source_with_protocol_config,
    normalize_model_ids, normalize_source_protocol_bindings,
};
#[cfg(test)]
use zenith_relay_core::{MessagesReasoningMode, SourceAdapter};

pub(crate) mod edit;
pub(crate) mod inspect;
mod support;
use support::SourceEditEffects;
use support::default_weight;
use support::empty_source_discovery;
use support::normalize_pricing_identity;
use support::responses_wire_api;

type CommandResult<T> = std::result::Result<T, CommandError>;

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
