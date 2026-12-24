use super::{AccountSummary, OperationalStatus, SourceSummary};
use crate::catalog::context_policy::{
    ModelContextSettings, ModelContextWindows, model_supports_text_context,
};
use crate::model_metadata::{ModelCapabilities, ReasoningMethod};
use crate::{
    ApiModelPriceOverride, CandidateRuntimeSnapshot, DefaultServiceTier, GatewayRequestPolicy,
    GatewayRuntime, ImageRequestPrice,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod availability;
mod order;

pub use availability::{model_has_api_source_route, pool_candidate_count};
pub use order::{
    ModelCatalogIdentity, ModelDisplayProjection, apply_member_model_display_order,
    apply_model_display_order, apply_model_display_order_with_catalog, apply_model_metadata,
    member_model_catalog,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewaySummary {
    #[serde(default)]
    pub tool_policy: crate::ToolPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_routing: Option<crate::PoolRoutingPolicy>,
    #[serde(default)]
    pub pool_rotation: super::PoolRotationView,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<super::GatewayLifecycle>,
    pub base_url: String,
    pub candidate_count: usize,
    pub visible_model_ids: Vec<String>,
    pub max_retry_candidates: u8,
    pub default_service_tier: DefaultServiceTier,
    #[serde(default)]
    pub models: Vec<ModelSummary>,
    /// Advisory identities for the complete member inventory, including models
    /// excluded by member rules. This map never grants runtime eligibility.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_catalog: BTreeMap<String, ModelCatalogIdentity>,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::PoolSaleDiscounts::is_empty"
    )]
    pub account_sale_discounts: crate::pricing::PoolSaleDiscounts,
    #[serde(default)]
    pub common_proxy_configured: bool,
    #[serde(default)]
    pub common_proxy_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common_proxy_id: Option<String>,
    #[serde(default)]
    pub account_proxy_required: bool,
    #[serde(default)]
    pub quota_request_timeout_seconds: u64,
    #[serde(flatten)]
    pub request_policy: GatewayRequestPolicy,
    /// Legacy snapshot key retained for older desktop/server clients.
    pub chatgpt_retry_until_available: bool,
    #[serde(default)]
    pub codex_text_models_enabled: bool,
    #[serde(default)]
    pub routing_order: Vec<CandidateRuntimeSnapshot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSummary {
    pub id: String,
    #[serde(default)]
    pub protocol_routes: Vec<super::ModelProtocolRoute>,
    pub enabled: bool,
    pub member_count: usize,
    #[serde(default)]
    pub codex_visible: bool,
    #[serde(default)]
    pub codex_display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_provider: Option<String>,
    /// Reference identity only. It does not rewrite the source model ID or
    /// make a hosted alias executable on another provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_source_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_canonical_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_last_updated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_status: Option<String>,
    /// Shared reference metadata and Relay defaults. These fields describe the
    /// model family, but never grant runtime access to a source or account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_reasoning_method: Option<ReasoningMethod>,
    #[serde(default)]
    pub catalog_reasoning_effort_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_default_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_reasoning_budget_min_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_reasoning_budget_max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_reasoning_budget_default_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_tool_call: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_structured_output: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_attachment: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_open_weights: Option<bool>,
    #[serde(default)]
    pub catalog_input_modalities: Vec<String>,
    #[serde(default)]
    pub catalog_output_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_context_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ModelContextSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_input_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_output_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_capabilities: Option<crate::model_metadata::ModelCapabilities>,
    pub input_micro_usd_per_million: Option<u64>,
    pub cached_input_micro_usd_per_million: Option<u64>,
    #[serde(default)]
    pub cache_write_5m_micro_usd_per_million: Option<u64>,
    #[serde(default)]
    pub cache_write_1h_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_30m_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_12h_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_micro_usd_per_million: Option<u64>,
    pub output_micro_usd_per_million: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_price: Option<crate::pricing::TokenPrice>,
    #[serde(default)]
    pub image_request_prices: Vec<ImageRequestPrice>,
    #[serde(default)]
    pub custom_price: bool,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    #[serde(default)]
    pub reasoning_supported_levels: Vec<String>,
    #[serde(default)]
    pub reasoning_allowed_levels: Vec<String>,
    #[serde(default)]
    pub reasoning_configurable: bool,
    /// At least one configured route carries a faster reference mode.
    #[serde(default)]
    pub speed_supported: bool,
    /// Reference modes narrowed by configured transports and route declarations.
    #[serde(default)]
    pub speed_tiers: Vec<DefaultServiceTier>,
    #[serde(default)]
    pub speed_tier: DefaultServiceTier,
    #[serde(default)]
    pub speed_configurable: bool,
}

pub fn apply_model_speed_summary(
    model: &mut ModelSummary,
    effective_tier: DefaultServiceTier,
    speed_tiers: Vec<DefaultServiceTier>,
) {
    let supported = speed_tiers
        .iter()
        .any(|tier| *tier != DefaultServiceTier::Standard);
    model.speed_tiers = speed_tiers;
    model.speed_supported = supported;
    model.speed_configurable = supported;
    model.speed_tier = if model.speed_tiers.contains(&effective_tier) {
        effective_tier
    } else {
        DefaultServiceTier::Standard
    };
}

/// Applies the configured pool policy to the local runtime snapshot.
#[cfg(test)]
pub fn apply_pool_model_configuration(
    models: &mut [ModelSummary],
    sources: &[SourceSummary],
    accounts: &[AccountSummary],
    model_price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
    model_reasoning_allowed_levels: &BTreeMap<String, Vec<String>>,
    model_service_tier_overrides: &BTreeMap<String, DefaultServiceTier>,
    runtime: Option<&GatewayRuntime>,
) {
    apply_pool_model_configuration_with_context(
        models,
        PoolModelConfigurationInput {
            sources,
            accounts,
            model_price_overrides,
            model_reasoning_allowed_levels,
            model_context_policies: &BTreeMap::new(),
            profiles: None,
            model_service_tier_overrides,
            runtime,
            streaming_only: false,
        },
    );
}

#[derive(Clone, Copy)]
pub struct PoolModelConfigurationInput<'a> {
    pub profiles: Option<(
        &'a crate::model_metadata::rules::ModelRulesMap,
        &'a crate::model_metadata::ModelMetadataCatalog,
    )>,
    pub sources: &'a [SourceSummary],
    pub accounts: &'a [AccountSummary],
    pub model_price_overrides: &'a BTreeMap<String, ApiModelPriceOverride>,
    pub model_reasoning_allowed_levels: &'a BTreeMap<String, Vec<String>>,
    pub model_context_policies: &'a BTreeMap<String, crate::ModelContextPolicy>,
    pub model_service_tier_overrides: &'a BTreeMap<String, DefaultServiceTier>,
    pub runtime: Option<&'a GatewayRuntime>,
    /// Restrict the published routes, not the general model inventory or policies.
    pub streaming_only: bool,
}

pub fn apply_pool_model_configuration_with_context(
    models: &mut [ModelSummary],
    input: PoolModelConfigurationInput<'_>,
) {
    let PoolModelConfigurationInput {
        profiles,
        sources,
        accounts,
        model_price_overrides,
        model_reasoning_allowed_levels,
        model_context_policies,
        model_service_tier_overrides,
        runtime,
        streaming_only,
    } = input;
    let routes = match profiles {
        None => super::model_protocols::ModelProtocolIndex::new(sources, accounts),
        Some(_) => {
            super::model_protocols::ModelProtocolIndex::with_profiles(sources, accounts, profiles)
        }
    };
    let block_degraded_routes = runtime.is_none_or(GatewayRuntime::block_degraded_routes_enabled);
    for model in models {
        let model_id = model.id.clone();
        let model_key = crate::model_id_key(&model_id);
        if let Some(price) = model_price_overrides.get(&model_key) {
            let cache_write_route = routes.has_cache_write_pricing(&model_id);
            model.input_micro_usd_per_million = Some(price.input_micro_usd_per_million);
            model.cached_input_micro_usd_per_million = price.cached_input_micro_usd_per_million;
            model.cache_write_5m_micro_usd_per_million = cache_write_route
                .then_some(price.cache_write_5m_micro_usd_per_million)
                .flatten();
            model.cache_write_1h_micro_usd_per_million = cache_write_route
                .then_some(price.cache_write_1h_micro_usd_per_million)
                .flatten();
            model.output_micro_usd_per_million = Some(price.output_micro_usd_per_million);
            model.cache_write_micro_usd_per_million = price.cache_write_micro_usd_per_million;
            model.cache_write_30m_micro_usd_per_million =
                price.cache_write_30m_micro_usd_per_million;
            model.cache_write_12h_micro_usd_per_million =
                price.cache_write_12h_micro_usd_per_million;
            model.token_price = Some((*price).into());
            model.custom_price = true;
        }
        let runtime_capabilities = runtime.map(|runtime| runtime.model_capabilities(&model_id));
        let fallback;
        let route_reference = if streaming_only {
            if let Some(catalog) = model.catalog_capabilities.as_ref() {
                catalog
            } else {
                fallback = ModelCapabilities::unknown_model();
                &fallback
            }
        } else if let Some(capabilities) = runtime_capabilities.as_ref() {
            capabilities
        } else {
            fallback = model
                .catalog_capabilities
                .clone()
                .unwrap_or_else(|| ModelCapabilities {
                    reasoning: model.catalog_reasoning,
                    reasoning_effort_levels: model.catalog_reasoning_effort_levels.clone(),
                    tool_call: model.catalog_tool_call,
                    structured_output: model.catalog_structured_output,
                    attachment: model.catalog_attachment,
                    ..Default::default()
                })
                .with_defaults();
            &fallback
        };
        model.protocol_routes =
            routes.projected_routes_for(&model_id, route_reference, streaming_only);
        let profile = profiles.and_then(|(map, _)| map.get(&model_key));
        if let Some(publisher) = profile.and_then(|p| p.publisher.as_ref()) {
            model.catalog_provider = Some(publisher.clone());
        }
        let custom_routes = profile.is_some_and(|p| {
            p.api != Default::default() || !p.sources.is_empty() || !p.subscriptions.is_empty()
        });
        let custom_levels = custom_routes.then(|| {
            model
                .protocol_routes
                .iter()
                .filter(|r| {
                    r.client_wire_api == crate::WireApi::Responses && r.supports_streaming()
                })
                .flat_map(|r| r.reasoning_efforts.iter().cloned())
                .collect::<Vec<_>>()
        });
        let reasoning_policy =
            crate::reasoning_policy_levels(model_reasoning_allowed_levels, &model_id);
        if streaming_only && let Some(allowed) = reasoning_policy {
            let allowed = crate::canonicalize_reasoning_levels(allowed);
            for route in &mut model.protocol_routes {
                route
                    .reasoning_efforts
                    .retain(|effort| allowed.contains(effort));
            }
        }
        // The streaming catalog narrows routes, not the generic picker flag.
        model.codex_visible = model.enabled
            && crate::codex_model_is_picker_eligible_for(&model_id, block_degraded_routes)
            && routes
                .routes_for(&model_id)
                .iter()
                .any(|route| route.client_wire_api == crate::WireApi::Responses);
        // Model Rules edits inventory, including offline or excluded members.
        // Keep declared modes intact here; each executable route above and the
        // request resolver apply their own protocol-specific restrictions.
        let reported_levels = runtime_capabilities.map_or_else(
            || model.catalog_reasoning_effort_levels.clone(),
            |capabilities| capabilities.reasoning_effort_levels,
        );
        apply_model_reasoning_summary(
            model,
            Some(custom_levels.unwrap_or(reported_levels)),
            reasoning_policy,
            true,
        );
        let speed_tiers = runtime.map_or_else(
            || {
                crate::catalog::model_service_tiers(
                    &model_id,
                    model
                        .catalog_capabilities
                        .as_ref()
                        .map(|capabilities| capabilities.service_tiers.as_slice())
                        .unwrap_or_default(),
                )
                .into_iter()
                .filter(|tier| routes.supports_service_tier(&model_id, *tier))
                .collect()
            },
            |runtime| runtime.model_supported_service_tiers(&model_id),
        );
        apply_model_speed_summary(
            model,
            model_service_tier_overrides
                .get(&model_key)
                .copied()
                .or_else(|| runtime.map(GatewayRuntime::default_service_tier))
                .unwrap_or(DefaultServiceTier::Standard),
            speed_tiers,
        );
        model.context = model_supports_text_context(
            &model.id,
            model.catalog_family.as_deref(),
            &model.catalog_output_modalities,
        )
        .then(|| {
            let native_accounts = accounts
                .iter()
                .filter(|account| {
                    account.in_pool
                        && account.enabled
                        && !account.draining
                        && account.secret_available
                        && account.proxy_available
                        && account.model_route().is_some()
                        && crate::ModelRules::from_allow_deny(
                            &account.allowed_models,
                            &account.excluded_models,
                        )
                        .allows(&model_id)
                        && account
                            .models
                            .iter()
                            .any(|id| crate::model_id_key(id) == model_key)
                })
                .map(|account| account.id.as_str())
                .collect::<Vec<_>>();
            let api_max = routes.api_windows.get(&model_key).copied();
            let (windows, origin) = runtime.map_or_else(
                || {
                    (
                        ModelContextWindows {
                            default_tokens: None,
                            maximum_tokens: native_accounts
                                .is_empty()
                                .then_some(api_max.or(model.catalog_context_limit))
                                .flatten(),
                        },
                        None,
                    )
                },
                |runtime| {
                    let (windows, origin) = runtime.context_evidence(
                        &model_id,
                        native_accounts.iter().copied(),
                        api_max,
                    );
                    (windows, profiles.map(|_| origin))
                },
            );
            let policy = model_context_policies
                .get(&model_key)
                .copied()
                .unwrap_or_default();
            ModelContextSettings {
                origin,
                ..windows.settings(policy)
            }
        });
    }
}

/// Applies shared reference reasoning levels and a narrowing operator override to a
/// pooled management model. A present empty override disables all levels. The
/// route flag covers both native OAuth accounts and API sources.
pub fn apply_model_reasoning_summary(
    model: &mut ModelSummary,
    reported_levels: Option<Vec<String>>,
    saved_manual_levels: Option<&[String]>,
    has_pool_route: bool,
) {
    model.reasoning_supported_levels =
        crate::canonicalize_reasoning_levels(reported_levels.unwrap_or_default());
    // A reasoning boolean is not an effort enum. Keep the levels unknown until
    // an automatic metadata source declares them explicitly.
    if has_pool_route {
        model.reasoning_allowed_levels = saved_manual_levels.map_or_else(
            || model.reasoning_supported_levels.clone(),
            |levels| {
                let mut allowed = crate::canonicalize_reasoning_levels(levels);
                allowed.retain(|level| model.reasoning_supported_levels.contains(level));
                allowed
            },
        );
    } else {
        model.reasoning_allowed_levels.clear();
    }
    model
        .reasoning_levels
        .clone_from(&model.reasoning_allowed_levels);
    model.reasoning_configurable = has_pool_route && !model.reasoning_supported_levels.is_empty();
}

/// Model-setting bodies accepted by the desktop commands.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetModelEnabledInput {
    pub model_id: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetModelReasoningInput {
    pub model_id: String,
    #[serde(default)]
    pub allowed_levels: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetModelServiceTierInput {
    pub model_id: String,
    pub service_tier: DefaultServiceTier,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetModelContextInput {
    pub model_id: String,
    pub context_policy: crate::ModelContextPolicy,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetModelOrderInput {
    pub model_ids: Vec<String>,
}
