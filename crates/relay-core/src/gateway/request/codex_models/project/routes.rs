use crate::gateway::request::codex_modes::CodexModes;
use crate::model_metadata::ModelMetadataCatalog;
use crate::runtime::{AccountTransport, AuthenticatedKey};
use crate::{DefaultServiceTier, GatewayRuntime, ModelTokenLimits, ProtocolFeature, WireApi};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct CodexCatalogRoutes<'a> {
    pub(super) native_account_ids: HashSet<String>,
    pub(super) siwc_account_ids: HashSet<String>,
    pub(super) accounts: crate::catalog::context_policy::AccountWindows,
    pub(super) has_accounts: bool,
    pub(super) api_max: Option<u64>,
    pub(super) limits: ModelTokenLimits,
    pub(super) efforts: Vec<String>,
    pub(super) modes: CodexModes<'a>,
    pub(super) policy: Option<Vec<String>>,
    pub(super) service_tiers: Vec<DefaultServiceTier>,
    pub(super) images_denied: bool,
    pub(super) other_modalities_denied: bool,
    pub(super) tools_denied: bool,
    pub(super) profiled: bool,
    pub(super) images: bool,
    pub(super) parallel: bool,
    pub(super) preferred: Option<String>,
}

impl<'a> CodexCatalogRoutes<'a> {
    pub(super) fn project(
        runtime: &GatewayRuntime,
        key: &AuthenticatedKey,
        model: &str,
        catalog: Option<&ModelMetadataCatalog>,
        declared_tiers: &[DefaultServiceTier],
        cards: &'a [(String, Value)],
        installed: Option<&'a Value>,
    ) -> Option<Self> {
        // Only streaming Responses routes may contribute to the picker.
        let mut routes = runtime
            .client_catalog_routes(key, model, WireApi::Responses, true, catalog)
            .peekable();
        routes.peek()?;

        let mut result = Self {
            images_denied: true,
            other_modalities_denied: true,
            tools_denied: true,
            policy: runtime.model_reasoning_policy_levels(model),
            ..Self::default()
        };
        let mut tiers = crate::catalog::model_service_tiers(model, declared_tiers)
            .into_iter()
            .map(|tier| (tier, false))
            .collect::<Vec<_>>();
        for route in routes {
            let projection = &route.projection;
            let caps = &projection.capabilities;
            result.profiled |= route.executor.profile.is_some();
            result.images |= caps.attachment == Some(true)
                && !projection.is_unsupported(ProtocolFeature::Images);
            result.parallel |=
                caps.parallel_tool_call == Some(true) && caps.tool_call != Some(false);
            if result.preferred.is_none() && route.executor.profile.is_some() {
                result.preferred.clone_from(&caps.default_reasoning_effort);
            }
            result.limits = result
                .limits
                .minimum_known(projection.capabilities.token_limits());
            result.images_denied &= projection.is_unsupported(ProtocolFeature::Images);
            result.other_modalities_denied &=
                projection.is_unsupported(ProtocolFeature::OtherModalities);
            result.tools_denied &= projection.is_unsupported(ProtocolFeature::FunctionTools);
            result
                .efforts
                .extend(route.reasoning(runtime).levels().cloned());
            let owned = cards.iter().filter_map(|(id, card)| {
                (Some(id) == route.executor.account_id.as_ref()).then_some(card)
            });
            result.modes.include(CodexModes::for_route(
                runtime,
                &route.executor,
                &projection.capabilities,
                owned,
                installed,
                result.policy.as_deref(),
            ));
            for (tier, available) in &mut tiers {
                *available = *available
                    || GatewayRuntime::route_supports_service_tier(&route.executor, *tier);
            }
            if let Some(id) = route.executor.account_id {
                result.has_accounts = true;
                let own = cards
                    .iter()
                    .find(|(owner, _)| owner == &id)
                    .map(|(_, card)| card);
                match route.executor.account_transport {
                    AccountTransport::NativeResponses => {
                        if let Some(card) = own.filter(|card| card["visibility"] != "hide") {
                            result.accounts.include(card, false);
                        }
                        result.native_account_ids.insert(id);
                    }
                    AccountTransport::Siwc => {
                        result.accounts.subscription(own, installed);
                        result.siwc_account_ids.insert(id);
                    }
                    AccountTransport::ExcelBasisPoints => {
                        result.accounts.subscription(None, installed)
                    }
                }
            } else {
                result.api_max = result
                    .api_max
                    .into_iter()
                    .chain(projection.capabilities.context_limit)
                    .min();
            }
        }
        result.service_tiers = tiers
            .into_iter()
            .filter_map(|(tier, available)| available.then_some(tier))
            .collect();
        Some(result)
    }
}
