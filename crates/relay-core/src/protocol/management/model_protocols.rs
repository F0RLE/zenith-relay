use super::{AccountSummary, SourceSummary};
use crate::model_metadata::{ModelCapabilities, RouteCapabilityProjection};
use crate::{
    CapabilityStatus, MessagesReasoningMode, ModelRules, ProtocolFeature, SourceAdapter, WireApi,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod projection;
use projection::{EndpointEvidence, EndpointEvidenceIndex};

/// Executable paths, independent from advisory model metadata and prices.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProtocolRoute {
    pub client_wire_api: WireApi,
    pub upstream_wire_api: WireApi,
    #[serde(default)]
    pub features: BTreeMap<ProtocolFeature, CapabilityStatus>,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    /// Most restrictive known ceilings among this route's eligible alternatives.
    #[serde(default, skip_serializing_if = "crate::ModelTokenLimits::is_empty")]
    pub token_limits: crate::ModelTokenLimits,
}

impl ModelProtocolRoute {
    pub fn supports_streaming(&self) -> bool {
        SourceAdapter::between(self.client_wire_api, self.upstream_wire_api).is_some()
            && self.features.get(&ProtocolFeature::Streaming)
                != Some(&CapabilityStatus::Unsupported)
    }

    /// Combine only executable streaming alternatives for the selected client.
    /// The reference remains authoritative for explicit model-wide exclusions.
    pub fn project_for_client(
        routes: &[Self],
        client: WireApi,
        reference: &ModelCapabilities,
    ) -> Option<RouteCapabilityProjection> {
        projection::project_for_client(routes, client, reference)
    }

    pub(super) fn project_reasoning(&mut self, fallback: &[String]) {
        if self.features.get(&ProtocolFeature::Reasoning) == Some(&CapabilityStatus::Unsupported) {
            self.reasoning_efforts.clear();
            return;
        }
        if self.reasoning_efforts.is_empty() {
            self.reasoning_efforts = fallback.to_vec();
        }
        self.reasoning_efforts =
            crate::canonicalize_reasoning_levels(std::mem::take(&mut self.reasoning_efforts));
        let adapter = SourceAdapter::between(self.client_wire_api, self.upstream_wire_api);
        self.reasoning_efforts.retain(|effort| {
            adapter.is_some_and(|adapter| {
                adapter.supports_reasoning_effort(MessagesReasoningMode::Adaptive, effort)
            })
        });
    }
}

/// Resolve each member once for a whole catalog projection. The index lives
/// only for this snapshot, so policy edits cannot leave cached routes behind.
#[derive(Default)]
pub(super) struct ModelProtocolIndex {
    routes: BTreeMap<String, Vec<ModelProtocolRoute>>,
    pub(super) api_windows: BTreeMap<String, u64>,
    endpoint_evidence: EndpointEvidenceIndex,
    cache_write_models: BTreeSet<String>,
    service_tiers: BTreeMap<String, Vec<crate::DefaultServiceTier>>,
}

impl ModelProtocolIndex {
    pub(super) fn new(sources: &[SourceSummary], accounts: &[AccountSummary]) -> Self {
        Self::with_profiles(sources, accounts, None)
    }

    pub(super) fn with_profiles(
        sources: &[SourceSummary],
        accounts: &[AccountSummary],
        profiles: Option<(
            &crate::model_metadata::rules::ModelRulesMap,
            &crate::model_metadata::ModelMetadataCatalog,
        )>,
    ) -> Self {
        let mut index = Self::default();
        for source in sources {
            let enabled =
                source.enabled && source.in_pool && !source.draining && source.secret_available;
            let rules =
                ModelRules::from_allow_deny(&source.allowed_models, &source.excluded_models);
            let protocols = source.routed_protocols();
            let route_capabilities = if enabled {
                projection::source_endpoints(&protocols.endpoints)
            } else {
                BTreeMap::new()
            };
            for binding in protocols.bindings.iter() {
                let upstream = binding.upstream_protocol().wire_api();
                for model in &binding.model_ids {
                    let key = crate::model_id_key(model);
                    // Editable inventory keeps its price fields while a member
                    // is offline or excluded; this does not grant a route.
                    if upstream == WireApi::Messages {
                        index.cache_write_models.insert(key.clone());
                    }
                    if enabled && rules.allows(model) {
                        let endpoint = route_capabilities
                            .get(&key)
                            .and_then(|endpoints| endpoints.get(&upstream));
                        let declared = endpoint.and_then(|route| route.service_tiers.as_deref());
                        index.insert_service_tiers(&key, upstream, declared);
                        let profile = profiles.and_then(|(profiles, catalog)| {
                            let settings = profiles.get(&key)?;
                            let rule = settings.sources.get(&source.id).unwrap_or(&settings.api);
                            if rule == &Default::default() {
                                return None;
                            }
                            let official = url::Url::parse(&source.base_url)
                                .is_ok_and(|url| url.host_str() == Some("api.deepseek.com"));
                            Some(Box::new(rule.for_wire(
                                Some(catalog),
                                catalog.capabilities_for(model),
                                false,
                                upstream,
                                official,
                            )))
                        });
                        if binding.wire_api == WireApi::Responses
                            && let Some((_, catalog)) = profiles
                        {
                            let caps = profile
                                .as_deref()
                                .cloned()
                                .unwrap_or_else(|| catalog.capabilities_for(model));
                            let projected =
                                caps.project_route(endpoint.map(AsRef::as_ref)).capabilities;
                            if projected.streaming != Some(false)
                                && let Some(limit) = projected.context_limit
                            {
                                index
                                    .api_windows
                                    .entry(key.clone())
                                    .and_modify(|max| *max = (*max).min(limit))
                                    .or_insert(limit);
                            }
                        }
                        index.insert(key, binding.wire_api, upstream, endpoint.cloned(), profile);
                    }
                }
            }
        }
        for account in accounts.iter().filter(|account| {
            account.enabled
                && account.in_pool
                && !account.draining
                && account.secret_available
                && account.proxy_available
        }) {
            let Some(route) = account.model_route() else {
                continue;
            };
            let rules =
                ModelRules::from_allow_deny(&account.allowed_models, &account.excluded_models);
            for model in account.models.iter().filter(|model| rules.allows(model)) {
                let key = crate::model_id_key(model);
                index.insert_service_tiers(&key, route.upstream, route.service_tiers);
                for client in WireApi::ALL_NATIVE
                    .into_iter()
                    .filter(|client| SourceAdapter::between(*client, route.upstream).is_some())
                {
                    let profile = profiles.and_then(|(profiles, catalog)| {
                        let method = match account.oauth_client_kind?.connector_id() {
                            "openai.siwc" => "siwc",
                            "openai.excel_bps" => "excel",
                            "openai.codex" => "codex",
                            _ => return None,
                        };
                        let rule = profiles.get(&key)?.subscriptions.get(method)?;
                        Some(Box::new(rule.apply(
                            Some(catalog),
                            catalog.capabilities_for(model),
                            true,
                        )))
                    });
                    index.insert(key.clone(), client, route.upstream, None, profile);
                }
            }
        }
        index
    }

    fn insert(
        &mut self,
        model: String,
        client: WireApi,
        upstream: WireApi,
        endpoint: EndpointEvidence,
        profile: Option<Box<ModelCapabilities>>,
    ) {
        self.endpoint_evidence
            .observe(&model, client, upstream, endpoint, profile);
        let routes = self.routes.entry(model).or_default();
        if routes
            .iter()
            .any(|route| route.client_wire_api == client && route.upstream_wire_api == upstream)
        {
            return;
        }
        routes.push(ModelProtocolRoute {
            client_wire_api: client,
            upstream_wire_api: upstream,
            // Reference metadata fills semantic fields after physical paths.
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
        });
    }

    pub(super) fn routes_for(&self, model: &str) -> &[ModelProtocolRoute] {
        self.routes
            .get(&crate::model_id_key(model))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(super) fn projected_routes_for(
        &self,
        model: &str,
        reference: &crate::model_metadata::ModelCapabilities,
        streaming_only: bool,
    ) -> Vec<ModelProtocolRoute> {
        let mut routes = self.routes_for(model).to_vec();
        self.endpoint_evidence
            .project(model, &mut routes, reference, streaming_only);
        routes
    }

    pub(super) fn has_cache_write_pricing(&self, model: &str) -> bool {
        self.cache_write_models
            .contains(&crate::model_id_key(model))
    }

    fn insert_service_tiers(
        &mut self,
        model: &str,
        upstream: WireApi,
        declared: Option<&[crate::DefaultServiceTier]>,
    ) {
        let available = self.service_tiers.entry(model.to_string()).or_default();
        for tier in crate::DefaultServiceTier::ALL {
            if crate::catalog::transport_supports_service_tier(tier, upstream, false, declared)
                && !available.contains(&tier)
            {
                available.push(tier);
            }
        }
    }

    pub(super) fn supports_service_tier(
        &self,
        model: &str,
        tier: crate::DefaultServiceTier,
    ) -> bool {
        tier == crate::DefaultServiceTier::Standard
            || self
                .service_tiers
                .get(&crate::model_id_key(model))
                .is_some_and(|tiers| tiers.contains(&tier))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ModelSummary;
    use serde_json::json;

    #[test]
    fn catalog_projection_preserves_filters_and_offline_cache_prices() {
        let ids = (0..256).map(|i| format!("model-{i}")).collect::<Vec<_>>();
        let source: SourceSummary = serde_json::from_value(json!({
            "id":"source", "name":"Synthetic", "enabled":true, "inPool":true,
            "draining":false, "operationalStatus":"rotation",
            "baseUrl":"https://example.test/v1", "wireApi":"responses",
            "models":ids, "allowedModels":[], "excludedModels":["MODEL-4"],
            "priority":0, "weight":1, "secretAvailable":true,
            "protocolConfig":{"capabilities":ids.iter().enumerate().map(|(i, id)| json!({
                "modelId":id, "upstreamWireApi":if i % 2 == 0 { "messages" } else { "responses" },
                "status":"declared", "origin":"catalog", "checkedAtMs":1
            })).collect::<Vec<_>>()}
        }))
        .unwrap();
        let mut offline = source.clone();
        offline.id = "offline".into();
        offline.enabled = false;
        offline.models = vec!["offline-model".into()];
        offline.protocol_config =
            crate::SourceProtocolConfig::automatic("https://example.test/v1/messages");
        let mut duplicate = source.clone();
        duplicate.id = "duplicate".into();
        let mut models = ids
            .iter()
            .chain(&offline.models)
            .map(|id| {
                serde_json::from_value(json!({"id":id,"enabled":true,"memberCount":1})).unwrap()
            })
            .collect::<Vec<ModelSummary>>();
        let prices = BTreeMap::from([(
            "offline-model".into(),
            crate::ApiModelPriceOverride {
                input_micro_usd_per_million: 1_000_000,
                cached_input_micro_usd_per_million: None,
                cache_write_5m_micro_usd_per_million: Some(1_250_000),
                cache_write_1h_micro_usd_per_million: Some(2_000_000),
                output_micro_usd_per_million: 5_000_000,
                ..Default::default()
            },
        )]);
        super::super::apply_pool_model_configuration(
            &mut models,
            &[source, offline, duplicate],
            &[],
            &prices,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
        );
        assert_eq!(models.len(), ids.len() + 1);
        for (i, model) in models[..ids.len()].iter().enumerate() {
            if i == 4 {
                assert!(model.protocol_routes.is_empty());
                assert!(!model.codex_visible);
                continue;
            }
            assert_eq!(model.protocol_routes.len(), WireApi::ALL_NATIVE.len());
            assert!(
                model
                    .protocol_routes
                    .iter()
                    .all(|route| route.upstream_wire_api
                        == if i % 2 == 0 {
                            WireApi::Messages
                        } else {
                            WireApi::Responses
                        })
            );
        }
        let offline = models.last().unwrap();
        assert!(offline.protocol_routes.is_empty());
        assert!(!offline.codex_visible);
        assert_eq!(
            offline.cache_write_5m_micro_usd_per_million,
            Some(1_250_000)
        );
        assert_eq!(
            offline.cache_write_1h_micro_usd_per_million,
            Some(2_000_000)
        );
    }

    #[test]
    fn model_projection_collects_paths_without_participant_semantic_fields() {
        let source: SourceSummary = serde_json::from_value(json!({
            "id":"source", "name":"Synthetic", "enabled":true, "inPool":true,
            "draining":false, "operationalStatus":"rotation",
            "baseUrl":"https://example.test/v1", "wireApi":"responses",
            "models":["future-model"], "allowedModels":[], "excludedModels":[],
            "priority":0, "weight":1, "secretAvailable":true,
            "protocolConfig":{"capabilities":[{
                "modelId":"future-model", "upstreamWireApi":"responses",
                "status":"unsupported", "origin":"catalog", "checkedAtMs":1,
                "features":{"text":"unsupported", "reasoning":"unsupported"}
            }]}
        }))
        .unwrap();
        let rejected = source
            .protocol_config
            .resolve(
                &source.base_url,
                &source.models,
                &source.protocol_bindings,
                source.wire_api,
            )
            .unwrap();
        let mut other = source.clone();
        other.id = "second-source".into();
        other.protocol_config.capabilities.clear();
        assert!(rejected.is_empty());
        assert!(
            ModelProtocolIndex::new(std::slice::from_ref(&source), &[])
                .routes_for("future-model")
                .is_empty()
        );
        let expected = other
            .protocol_config
            .resolve(
                &other.base_url,
                &other.models,
                &other.protocol_bindings,
                other.wire_api,
            )
            .unwrap();
        let index = ModelProtocolIndex::new(&[source, other], &[]);
        let routes = index.routes_for("future-model");
        assert_eq!(routes, index.routes_for("FUTURE-MODEL"));
        assert_eq!(routes.len(), expected.len());
        for route in routes {
            assert!(expected.iter().any(|binding| {
                binding.wire_api == route.client_wire_api
                    && binding
                        .adapter
                        .upstream_protocol(binding.wire_api)
                        .wire_api()
                        == route.upstream_wire_api
            }));
            assert!(route.features.is_empty());
            assert!(route.reasoning_efforts.is_empty());
        }
    }

    #[test]
    fn reasoning_projection_uses_the_selected_route_and_honors_explicit_unsupported() {
        let fallback = ["minimal", "low", "high", "Very high", "max", "ultra"].map(str::to_owned);
        for (upstream, expected) in [
            (
                WireApi::Responses,
                vec!["minimal", "low", "high", "xhigh", "max", "ultra"],
            ),
            (WireApi::Messages, vec!["low", "high", "xhigh", "max"]),
            (WireApi::Gemini, vec!["minimal", "low", "high"]),
        ] {
            let mut route = ModelProtocolRoute {
                client_wire_api: WireApi::Responses,
                upstream_wire_api: upstream,
                features: BTreeMap::new(),
                reasoning_efforts: Vec::new(),
                token_limits: Default::default(),
            };
            route.project_reasoning(&fallback);
            assert_eq!(route.reasoning_efforts, expected);
            route
                .features
                .insert(ProtocolFeature::Reasoning, CapabilityStatus::Unsupported);
            route.project_reasoning(&fallback);
            assert!(route.reasoning_efforts.is_empty());
        }
    }
}
