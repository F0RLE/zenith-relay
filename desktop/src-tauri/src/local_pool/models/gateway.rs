use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zenith_relay_core::{
    ApiModelPriceOverride, DefaultServiceTier, GatewayRequestPolicy, ModelContextPolicy,
    accounts::AccountRouteScope, deserialize_model_reasoning_allowed_levels,
    normalize_model_context_policies, normalize_model_ids,
    normalize_model_reasoning_allowed_levels, normalize_model_service_tier_overrides,
    usage::validate_model_price_overrides,
};

mod cards;
use cards::AccountCards;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BindScope {
    Localhost,
    Lan,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OpenCodeTransport {
    #[default]
    Auto,
    Websocket,
    Http,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewaySettings {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) application_protocols:
        BTreeMap<crate::launcher::settings::Application, zenith_relay_core::UpstreamProtocolPolicy>,
    #[serde(default)]
    pub(crate) opencode_transport: OpenCodeTransport,
    /// Explicit UI associations; each connection retains its own credential authority.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_routes: Vec<AccountRouteGroup>,
    #[serde(default, skip_serializing_if = "AccountCards::is_empty")]
    pub(in crate::local_pool) account_cards: AccountCards,
    #[serde(default, skip_serializing_if = "WeeklyCapacityCoverage::is_empty")]
    pub(crate) weekly_capacity_coverage: WeeklyCapacityCoverage,
    #[serde(default)]
    pub tool_policy: zenith_relay_core::ToolPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_routing: Option<zenith_relay_core::PoolRoutingPolicy>,
    pub enabled: bool,
    pub bind_scope: BindScope,
    pub port: u16,
    pub client_host: String,
    #[serde(default = "default_max_retry_candidates")]
    pub max_retry_candidates: u8,
    #[serde(default)]
    pub default_service_tier: DefaultServiceTier,
    #[serde(default)]
    pub image_base_model: Option<String>,
    #[serde(default)]
    pub common_proxy_configured: bool,
    #[serde(default)]
    pub account_proxy_required: bool,
    #[serde(default = "default_quota_request_timeout_seconds")]
    pub quota_request_timeout_seconds: u64,
    #[serde(flatten)]
    pub request_policy: GatewayRequestPolicy,
    /// Legacy persisted key for API text-route recovery, including non-ChatGPT
    /// clients. Retained so existing local settings survive upgrades.
    #[serde(default)]
    pub chatgpt_retry_until_available: bool,
    /// Explicit local opt-in; pool membership is configured separately.
    #[serde(default)]
    pub codex_text_models_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_refresh_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_refresh_error_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub client_catalog_refresh_failures:
        BTreeMap<CatalogRefreshClient, ClientCatalogRefreshFailure>,
    #[serde(default)]
    pub hidden_models: Vec<String>,
    #[serde(default)]
    pub model_price_overrides: BTreeMap<String, ApiModelPriceOverride>,
    #[serde(
        default,
        skip_serializing_if = "zenith_relay_core::pricing::PoolSaleDiscounts::is_empty"
    )]
    pub account_sale_discounts: zenith_relay_core::pricing::PoolSaleDiscounts,
    #[serde(
        default,
        alias = "modelReasoningOverrides",
        deserialize_with = "deserialize_model_reasoning_allowed_levels"
    )]
    pub model_reasoning_allowed_levels: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub model_service_tier_overrides: BTreeMap<String, DefaultServiceTier>,
    #[serde(default)]
    pub model_context_policies: BTreeMap<String, ModelContextPolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_profiles: zenith_relay_core::model_metadata::rules::ModelRulesMap,
    #[serde(default)]
    pub model_display_order: Vec<String>,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        Self {
            application_protocols: BTreeMap::new(),
            opencode_transport: OpenCodeTransport::Auto,
            account_routes: Vec::new(),
            account_cards: AccountCards::default(),
            weekly_capacity_coverage: WeeklyCapacityCoverage::default(),
            tool_policy: Default::default(),
            enabled: false,
            bind_scope: BindScope::Localhost,
            port: DEFAULT_GATEWAY_PORT,
            client_host: "127.0.0.1".to_string(),
            max_retry_candidates: DEFAULT_MAX_RETRY_CANDIDATES,
            pool_routing: Some(zenith_relay_core::PoolRoutingPolicy::default()),
            default_service_tier: DefaultServiceTier::Standard,
            image_base_model: None,
            common_proxy_configured: false,
            account_proxy_required: false,
            quota_request_timeout_seconds: DEFAULT_QUOTA_REQUEST_TIMEOUT_SECONDS,
            request_policy: GatewayRequestPolicy::default(),
            chatgpt_retry_until_available: false,
            codex_text_models_enabled: false,
            catalog_refresh_error: None,
            catalog_refresh_error_at_ms: None,
            client_catalog_refresh_failures: BTreeMap::new(),
            hidden_models: Vec::new(),
            model_price_overrides: BTreeMap::new(),
            account_sale_discounts: Default::default(),
            model_reasoning_allowed_levels: BTreeMap::new(),
            model_service_tier_overrides: BTreeMap::new(),
            model_context_policies: BTreeMap::new(),
            model_profiles: BTreeMap::new(),
            model_display_order: Vec::new(),
        }
    }
}

impl GatewaySettings {
    pub(in crate::local_pool) fn client_base_url(&self) -> String {
        format!("http://{}:{}/v1", self.client_host, self.port)
    }

    pub fn account_route_group(&self, account_id: &str) -> Option<&AccountRouteGroup> {
        AccountRouteGroup::containing(&self.account_routes, account_id)
    }

    pub(in crate::local_pool) fn account_route_scope<'a>(
        &'a self,
        account_id: &'a str,
    ) -> AccountRouteScope<'a> {
        AccountRouteScope::resolve(&self.account_routes, account_id)
    }

    pub(in crate::local_pool) fn account_device_identity(
        &self,
        account_id: &str,
    ) -> zenith_relay_core::providers::chatgpt::AccountDeviceIdentity {
        zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
            self.account_device_profile_id(account_id),
        )
    }

    pub fn account_route_is_selected(&self, account_id: &str) -> bool {
        self.account_route_scope(account_id).selected_id() == account_id
    }

    pub fn pool_conservative_mode(&self) -> bool {
        self.pool_routing
            .as_ref()
            .is_some_and(|policy| policy.conservative)
    }

    pub fn retain_account_routes(&mut self, accounts: &[LocalAccountRecord]) {
        if self.account_routes.is_empty() {
            return;
        }
        let ids = accounts
            .iter()
            .map(|account| account.account.id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        self.account_routes.retain_mut(|group| {
            group.account_ids.retain(|id| ids.contains(id.as_str()));
            if group
                .notes_account_id
                .as_deref()
                .is_some_and(|id| !ids.contains(id))
            {
                group.notes_account_id = None;
            }
            // Never select a replacement implicitly when a connection leaves.
            group.account_ids.len() > 1 && group.contains(&group.selected_account_id)
        });
    }

    pub fn pool_routing_for(
        &self,
        sources: &[ProviderSourceRecord],
        accounts: &[LocalAccountRecord],
    ) -> zenith_relay_core::PoolRoutingPolicy {
        zenith_relay_core::resolve_pool_routing(
            self.pool_routing.as_ref(),
            sources
                .iter()
                .filter(|m| m.in_pool)
                .map(|m| {
                    (
                        zenith_relay_core::PoolMemberKind::Source,
                        m.id.clone(),
                        m.priority,
                        m.weight,
                    )
                })
                .chain(
                    accounts
                        .iter()
                        .filter(|m| {
                            m.account.in_pool && self.account_route_is_selected(&m.account.id)
                        })
                        .map(|m| {
                            (
                                zenith_relay_core::PoolMemberKind::Account,
                                m.account.id.clone(),
                                m.priority,
                                m.weight,
                            )
                        }),
                )
                .collect(),
        )
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        zenith_relay_core::accounts::validate_account_route_groups(&self.account_routes)?;
        if self.port < 1024 {
            return Err("gateway port must be between 1024 and 65535");
        }
        if self.client_host != "127.0.0.1" && self.client_host != "localhost" {
            return Err("local gateway host must be localhost or 127.0.0.1");
        }
        if !zenith_relay_core::protocol::max_retry_candidates_in_range(self.max_retry_candidates) {
            return Err("max retry candidates must be between 1 and 8");
        }
        if let Some(policy) = &self.pool_routing {
            policy.validate()?;
        }
        if self
            .image_base_model
            .as_deref()
            .is_some_and(|model| model.len() > 256 || model.chars().any(char::is_control))
        {
            return Err("image base model id is invalid");
        }
        if !zenith_relay_core::protocol::quota_request_timeout_in_range(
            self.quota_request_timeout_seconds,
        ) {
            return Err("quota request timeout must be between 10 and 20 seconds");
        }
        validate_model_price_overrides(&self.model_price_overrides)?;
        normalize_model_reasoning_allowed_levels(self.model_reasoning_allowed_levels.clone())?;
        normalize_model_service_tier_overrides(self.model_service_tier_overrides.clone())?;
        normalize_model_context_policies(self.model_context_policies.clone())?;
        for (model, profile) in &self.model_profiles {
            if !zenith_relay_core::is_valid_model_id(model)
                || zenith_relay_core::model_id_key(model) != *model
            {
                return Err("invalid profile model id");
            }
            profile.validate()?;
        }
        if normalize_model_ids(self.model_display_order.iter()) != self.model_display_order {
            return Err("model display order is invalid");
        }
        Ok(())
    }
}

fn default_quota_request_timeout_seconds() -> u64 {
    DEFAULT_QUOTA_REQUEST_TIMEOUT_SECONDS
}

fn default_max_retry_candidates() -> u8 {
    DEFAULT_MAX_RETRY_CANDIDATES
}
