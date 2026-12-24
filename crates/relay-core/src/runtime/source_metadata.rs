use super::{
    AccountTransport, AuthenticatedKey, ChatGptAccountExecutor, ExecutorRoute, GatewayRuntime,
};
use crate::catalog::reasoning_policy_levels;
use crate::model_metadata::rules::RouteProfile;
use crate::model_metadata::{ModelCapabilities, ModelMetadataCatalog, RouteCapabilityProjection};
use crate::protocol::ModelSummary;
use crate::providers::chatgpt::BasisPointsModel;
use crate::{CandidateScope, PoolScheduler, ProtocolFeature, WireApi};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

impl ExecutorRoute {
    pub(crate) fn projection(
        &self,
        catalog: Option<&ModelMetadataCatalog>,
    ) -> RouteCapabilityProjection {
        let original = catalog
            .and_then(|c| c.resolve(&self.source_model))
            .map(|m| &m.capabilities);
        let Some(profile) = self.profile.as_deref() else {
            return original
                .unwrap_or(&ModelCapabilities::default())
                .project_route(self.route_capability.as_ref());
        };
        let wire = self
            .adapter
            .upstream_protocol(self.client_wire_api)
            .wire_api();
        let caps = profile.for_wire(
            catalog,
            original
                .cloned()
                .unwrap_or_else(ModelCapabilities::unknown_model),
            self.account_id.is_some(),
            wire,
            self.upstream_url.host_str() == Some("api.deepseek.com"),
        );
        caps.project_route(self.route_capability.as_ref())
    }
}

pub(crate) struct ClientCatalogRoute {
    pub(crate) executor: ExecutorRoute,
    pub(crate) projection: RouteCapabilityProjection,
}

impl ClientCatalogRoute {
    pub(crate) fn reasoning(&self, runtime: &GatewayRuntime) -> ClientRouteReasoning<'_> {
        let executor = &self.executor;
        let basis_points_model = if executor.account_transport == AccountTransport::ExcelBasisPoints
        {
            runtime
                .fresh_basis_points_access(&executor.candidate_id)
                .and_then(|access| access.model(&executor.source_model).cloned())
        } else {
            None
        };
        ClientRouteReasoning {
            route: self,
            basis_points_model,
        }
    }
}

pub(crate) struct ClientRouteReasoning<'a> {
    route: &'a ClientCatalogRoute,
    basis_points_model: Option<BasisPointsModel>,
}

impl ClientRouteReasoning<'_> {
    pub(crate) fn supports(&self, effort: &str) -> bool {
        let executor = &self.route.executor;
        executor.adapter.supports_reasoning_effort_for_model(
            executor.reasoning_mode,
            effort,
            &self.route.projection.capabilities,
        ) && (executor.account_transport != AccountTransport::ExcelBasisPoints
            || self
                .basis_points_model
                .as_ref()
                .is_some_and(|model| model.supports_reasoning_effort(effort)))
    }

    pub(crate) fn levels(&self) -> impl Iterator<Item = &String> {
        self.route
            .projection
            .capabilities
            .reasoning_effort_levels
            .iter()
            .filter(|effort| self.supports(effort))
    }
}

impl GatewayRuntime {
    pub(crate) fn route_profile(
        &self,
        model: &str,
        source: &str,
        transport: Option<AccountTransport>,
    ) -> Option<Box<RouteProfile>> {
        let profiles = crate::poison::read(&self.model_state.profiles);
        if profiles.is_empty() {
            return None;
        }
        let profile = profiles.get(&crate::model_id_key(model))?;
        let settings = match transport {
            None => profile.sources.get(source).unwrap_or(&profile.api),
            Some(method) => profile.subscriptions.get(match method {
                AccountTransport::NativeResponses => "codex",
                AccountTransport::Siwc => "siwc",
                AccountTransport::ExcelBasisPoints => "excel",
            })?,
        };
        (settings != &RouteProfile::default()).then(|| Box::new(settings.clone()))
    }

    /// Returns only account routes that speak the native Responses contract.
    /// Excel / Basis Points is an explicit Relay transport and must remain
    /// visible in Relay while avoiding native Codex picker metadata such as
    /// Fast and Ultrafast tiers that its upstream does not confirm.
    pub(crate) fn codex_model_native_responses_account_ids(
        &self,
        key: &AuthenticatedKey,
        model: &str,
    ) -> Vec<String> {
        let Some(model) = self.resolve_model(key, model) else {
            return Vec::new();
        };
        let scope = key.scope_snapshot();
        let scheduler = self.lock_scheduler();
        self.configured_model_accounts(&scheduler, &scope, &model)
            .filter(|account| account.transport() == AccountTransport::NativeResponses)
            .map(|account| account.id.clone())
            .collect()
    }

    pub(super) fn configured_model_accounts<'a>(
        &'a self,
        scheduler: &'a PoolScheduler,
        scope: &'a CandidateScope,
        model: &'a str,
    ) -> impl Iterator<Item = &'a ChatGptAccountExecutor> + 'a {
        self.account_state
            .executors
            .values()
            .filter(move |account| {
                scheduler.candidate(&account.id).is_some_and(|candidate| {
                    candidate.is_configured(model, &[WireApi::Responses], scope)
                }) && account.has_saved_model(model)
            })
    }

    pub(crate) fn api_source_candidate_ids(&self) -> HashSet<String> {
        self.source_state
            .sources
            .iter()
            .filter(|(_, source)| source.is_routable())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Model information comes from the shared reference catalog, never a
    /// participant's optional capability fields.
    pub fn model_reasoning_levels(&self, model: &str) -> Vec<String> {
        crate::canonicalize_reasoning_levels(self.model_capabilities(model).reasoning_effort_levels)
    }

    pub(crate) fn reference_catalog_snapshot(&self) -> Option<Arc<ModelMetadataCatalog>> {
        self.provider_metadata
            .reference_catalog
            .as_ref()
            .map(|catalog| catalog.snapshot())
    }

    pub(crate) fn model_capabilities(&self, model: &str) -> ModelCapabilities {
        self.reference_catalog_snapshot()
            .map(|catalog| catalog.capabilities_for(model))
            .unwrap_or_else(ModelCapabilities::unknown_model)
    }

    pub(crate) fn model_reasoning_policy_levels(&self, model: &str) -> Option<Vec<String>> {
        let configured = crate::poison::mutex(&self.model_state.reasoning_allowed_levels);
        reasoning_policy_levels(&configured, model).map(ToOwned::to_owned)
    }

    /// Match picker projections to the client's required execution mode without
    /// changing generic inventory or replacing request admission checks.
    pub(crate) fn client_catalog_routes<'a>(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        client: WireApi,
        stream: bool,
        catalog: Option<&'a ModelMetadataCatalog>,
    ) -> impl Iterator<Item = ClientCatalogRoute> + use<'a> {
        self.configured_executor_routes(key, model, &[client], stream)
            .into_iter()
            .filter_map(move |executor| {
                let projection = executor.projection(catalog);
                if stream && projection.is_unsupported(ProtocolFeature::Streaming) {
                    return None;
                }
                Some(ClientCatalogRoute {
                    executor,
                    projection,
                })
            })
    }

    /// Limit a prepared profile catalog to routes configured for its live key.
    /// This does not reserve capacity or consult temporary quota and cooldowns.
    pub fn retain_streaming_profile_models(
        &self,
        key_id: &str,
        secret: &str,
        models: &mut Vec<ModelSummary>,
    ) -> bool {
        let Some(key) = self
            .authenticate_secret(secret)
            .filter(|key| key.id == key_id)
        else {
            models.clear();
            return false;
        };
        let catalog = self.reference_catalog_snapshot();
        models.retain_mut(|model| {
            if !model.enabled {
                return false;
            }
            let Some(id) = self.resolve_model(&key, &model.id) else {
                return false;
            };
            let mut upstreams_by_client = BTreeMap::<WireApi, Vec<WireApi>>::new();
            model.protocol_routes.retain(|route| {
                let client = route.client_wire_api;
                key.allows_client_protocol(client)
                    && upstreams_by_client
                        .entry(client)
                        .or_insert_with(|| {
                            self.client_catalog_routes(&key, &id, client, true, catalog.as_deref())
                                .map(|route| {
                                    route.executor.adapter.upstream_protocol(client).wire_api()
                                })
                                .collect()
                        })
                        .contains(&route.upstream_wire_api)
            });
            !model.protocol_routes.is_empty()
        });
        true
    }

    pub(crate) fn client_reasoning_levels(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        client: WireApi,
        stream: bool,
    ) -> Vec<String> {
        let catalog = self.reference_catalog_snapshot();
        let mut levels = Vec::new();
        for route in self.client_catalog_routes(key, model, client, stream, catalog.as_deref()) {
            levels.extend(route.reasoning(self).levels().cloned());
        }
        crate::canonicalize_reasoning_levels(levels)
    }
}
