use super::{AuthenticatedKey, ExecutorRoute, GatewayRuntime};
use crate::WireApi;
use crate::catalog::reasoning_policy_levels;
use crate::protocol::ModelSummary;
use crate::providers::chatgpt::OAuthClientKind;
use std::collections::{BTreeMap, HashSet};

impl GatewayRuntime {
    pub(crate) fn visible_account_models(&self, key: &AuthenticatedKey) -> Vec<String> {
        let models = self.visible_models(key, &[WireApi::Responses], crate::unix_time_ms());
        let scope = key.scope_snapshot();
        let basis_points_models = self.basis_points_model_snapshot();
        let scheduler = self.lock_scheduler();
        // Filter the shared ordered catalog instead of rebuilding it from
        // account/model BTreeMaps, which would replace catalog order with
        // alphabetical order. Keep the account-only inventory boundary.
        models
            .into_iter()
            .filter(|display_id| {
                let Some(model) = self.resolve_model(key, display_id) else {
                    return false;
                };
                self.account_state.executors.values().any(|account| {
                    let inventory = crate::poison::read(&account.model_inventory);
                    inventory.canonical_id(&model).is_some()
                        && basis_points_models.model_available(&account.id, &model)
                        && scheduler.candidate(&account.id).is_some_and(|candidate| {
                            candidate.is_catalog_visible(&model, &[WireApi::Responses], &scope)
                        })
                })
            })
            .collect()
    }

    pub(crate) fn codex_model_chatgpt_account_ids_for_resolved(
        &self,
        key: &AuthenticatedKey,
        model: &str,
    ) -> Vec<String> {
        self.configured_account_ids(key, model, None)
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
        self.configured_account_ids(key, &model, Some(OAuthClientKind::Codex))
    }

    fn configured_account_ids(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        kind: Option<OAuthClientKind>,
    ) -> Vec<String> {
        let scope = key.scope_snapshot();
        let scheduler = self.lock_scheduler();
        self.account_state
            .executors
            .values()
            .filter(|account| {
                kind.is_none_or(|kind| account.oauth_client_kind == kind)
                    && crate::poison::read(&account.model_inventory)
                        .canonical_id(model)
                        .is_some()
                    && scheduler.candidate(&account.id).is_some_and(|candidate| {
                        candidate.is_configured(model, &[WireApi::Responses], &scope)
                    })
            })
            .map(|account| account.id.clone())
            .collect()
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

    pub(crate) fn codex_model_display_name(&self, model: &str) -> String {
        self.provider_metadata
            .reference_catalog
            .as_ref()
            .map(|catalog| catalog.snapshot().codex_display_name(model))
            .unwrap_or_else(|| crate::codex_model_display_name(model))
    }

    pub(crate) fn model_capabilities(
        &self,
        model: &str,
    ) -> crate::model_metadata::ModelCapabilities {
        self.provider_metadata
            .reference_catalog
            .as_ref()
            .map(|catalog| catalog.snapshot().capabilities_for(model))
            .unwrap_or_else(crate::model_metadata::ModelCapabilities::unknown_model)
    }

    pub(crate) fn model_reasoning_policy_levels(&self, model: &str) -> Option<Vec<String>> {
        let configured = crate::poison::mutex(&self.model_state.reasoning_allowed_levels);
        reasoning_policy_levels(&configured, model).map(ToOwned::to_owned)
    }

    /// Match picker projections to the client's required execution mode without
    /// changing generic inventory or replacing request admission checks.
    pub(crate) fn client_catalog_routes(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        client: WireApi,
        stream: bool,
    ) -> Vec<ExecutorRoute> {
        self.configured_executor_routes(key, model, &[client], stream)
            .into_iter()
            .filter(|route| {
                !stream
                    || self
                        .model_capabilities(&route.source_model)
                        .protocol_features_for_route(route.route_capability.as_ref())
                        .get(&crate::ProtocolFeature::Streaming)
                        != Some(&crate::CapabilityStatus::Unsupported)
            })
            .collect()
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
        let protocols = key.client_wire_apis.as_deref().map_or_else(
            super::all_native_wire_apis,
            super::client_wire_apis_to_native,
        );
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
                protocols.contains(&client)
                    && upstreams_by_client
                        .entry(client)
                        .or_insert_with(|| {
                            self.client_catalog_routes(&key, &id, client, true)
                                .into_iter()
                                .map(|route| route.adapter.upstream_protocol(client).wire_api())
                                .collect()
                        })
                        .contains(&route.upstream_wire_api)
            });
            !model.protocol_routes.is_empty()
        });
        true
    }

    /// Most restrictive known limits among the supplied routes. This projection
    /// is for a shared API picker, never an owning account's native model card.
    pub(crate) fn token_limits_for_routes(
        &self,
        routes: &[ExecutorRoute],
    ) -> crate::ModelTokenLimits {
        let mut limits = crate::ModelTokenLimits::default();
        for route in routes {
            let capabilities = self
                .model_capabilities(&route.source_model)
                .for_route(route.route_capability.as_ref());
            let minimum =
                |left: Option<u64>, right: Option<u64>| left.into_iter().chain(right).min();
            limits.context = minimum(limits.context, capabilities.context_limit);
            limits.input = minimum(limits.input, capabilities.input_limit);
            limits.output = minimum(limits.output, capabilities.output_limit);
        }
        limits
    }

    pub(crate) fn client_reasoning_levels(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        client: WireApi,
        stream: bool,
    ) -> Vec<String> {
        self.reasoning_levels_for_routes(&self.client_catalog_routes(key, model, client, stream))
    }

    pub(crate) fn reasoning_levels_for_routes(&self, routes: &[ExecutorRoute]) -> Vec<String> {
        let mut levels = Vec::new();
        for route in routes {
            let capabilities = self
                .model_capabilities(&route.source_model)
                .for_route(route.route_capability.as_ref());
            let fallback = &capabilities.reasoning_effort_levels;
            levels.extend(
                fallback
                    .iter()
                    .filter(|level| {
                        self.basis_points_reasoning_available(
                            &route.candidate_id,
                            &route.source_model,
                            level,
                        ) && route.adapter.supports_reasoning_effort_for_model(
                            route.reasoning_mode,
                            level,
                            &capabilities,
                        )
                    })
                    .cloned(),
            );
        }
        crate::canonicalize_reasoning_levels(levels)
    }
}
