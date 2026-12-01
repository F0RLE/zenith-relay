use crate::model_metadata::ModelMetadataCatalog;
use crate::runtime::{AccountTransport, AuthenticatedKey};
use crate::{DefaultServiceTier, GatewayRuntime, ModelTokenLimits, ProtocolFeature, WireApi};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct CodexCatalogRoutes {
    pub(super) native_account_ids: HashSet<String>,
    pub(super) limits: ModelTokenLimits,
    pub(super) efforts: Vec<String>,
    pub(super) ultra_available: bool,
    pub(super) service_tiers: Vec<DefaultServiceTier>,
    pub(super) images_denied: bool,
    pub(super) tools_denied: bool,
}

impl CodexCatalogRoutes {
    pub(super) fn project(
        runtime: &GatewayRuntime,
        key: &AuthenticatedKey,
        model: &str,
        catalog: Option<&ModelMetadataCatalog>,
        declared_tiers: &[DefaultServiceTier],
    ) -> Option<Self> {
        // Only streaming Responses routes may contribute to the picker.
        let mut routes = runtime
            .client_catalog_routes(key, model, WireApi::Responses, true, catalog)
            .peekable();
        routes.peek()?;

        let mut result = Self {
            images_denied: true,
            tools_denied: true,
            ..Self::default()
        };
        let mut tiers = crate::catalog::model_service_tiers(model, declared_tiers)
            .into_iter()
            .map(|tier| (tier, false))
            .collect::<Vec<_>>();
        for route in routes {
            let projection = &route.projection;
            result.limits = result
                .limits
                .minimum_known(projection.capabilities.token_limits());
            result.images_denied &= projection.is_unsupported(ProtocolFeature::Images);
            result.tools_denied &= projection.is_unsupported(ProtocolFeature::FunctionTools);
            let reasoning = route.reasoning(runtime);
            result.efforts.extend(reasoning.levels().cloned());
            result.ultra_available = result.ultra_available || reasoning.supports("ultra");
            for (tier, available) in &mut tiers {
                *available = *available
                    || GatewayRuntime::route_supports_service_tier(&route.executor, *tier);
            }
            if route.executor.account_transport == AccountTransport::NativeResponses
                && let Some(id) = route.executor.account_id
            {
                result.native_account_ids.insert(id);
            }
        }
        result.service_tiers = tiers
            .into_iter()
            .filter_map(|(tier, available)| available.then_some(tier))
            .collect();
        Some(result)
    }
}
