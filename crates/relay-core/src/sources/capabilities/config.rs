use super::*;
use crate::model_metadata::ModelMetadataCatalog;

/// Effective endpoint observations and bindings resolved from the same source.
pub struct SourceProtocolSnapshot {
    /// Discovery evidence remains available even when binding validation fails.
    pub config: SourceProtocolConfig,
    pub bindings: Result<Vec<SourceProtocolBinding>>,
}

impl ModelEndpointCapability {
    pub(in crate::sources) fn merge_observation(&mut self, observation: &Self) {
        // Feature-only observations do not establish or erase the protocol
        // selected by an endpoint declaration.
        if observation.status != CapabilityStatus::Unknown
            && (self.status != CapabilityStatus::Unsupported
                || observation.status == CapabilityStatus::Unsupported)
        {
            self.status = observation.status;
            self.origin = observation.origin;
            self.checked_at_ms = observation.checked_at_ms;
        }
        // A refresh replaces its own catalog rows, not another authority's
        // explicit exclusion that is still present.
        for (&feature, &status) in &observation.features {
            self.features
                .entry(feature)
                .and_modify(|existing| {
                    if *existing != CapabilityStatus::Unsupported {
                        *existing = status;
                    }
                })
                .or_insert(status);
        }
        if !observation.reasoning_efforts.is_empty() {
            self.reasoning_efforts = observation.reasoning_efforts.clone();
        }
        if observation.service_tiers.is_some() {
            self.service_tiers = observation.service_tiers.clone();
        }
        if observation.origin == CapabilityOrigin::Catalog {
            let limits = observation.token_limits.validated();
            if !limits.is_empty() {
                self.token_limits = limits;
            }
        }
    }
}

impl SourceProtocolConfig {
    pub fn effective_capabilities(
        &self,
        base_url: &str,
        models: &[String],
    ) -> Vec<ModelEndpointCapability> {
        let hint = self.pinned_upstream(base_url);
        let profile = service_protocols(base_url);
        let mut indexed = BTreeMap::<_, Vec<_>>::new();
        for capability in &self.capabilities {
            // Legacy generation probes are diagnostic records, not routing or
            // model-capability evidence. Never let them override discovery.
            if capability.origin == CapabilityOrigin::GenerationProbe {
                continue;
            }
            if capability.status == CapabilityStatus::Unknown
                && (!matches!(
                    capability.origin,
                    CapabilityOrigin::Catalog | CapabilityOrigin::Manual
                ) || (capability.features.is_empty()
                    && capability.reasoning_efforts.is_empty()
                    && capability.token_limits.is_empty()
                    && capability.service_tiers.is_none()))
            {
                continue;
            }
            indexed
                .entry((
                    crate::model_id_key(&capability.model_id),
                    capability.upstream_wire_api,
                ))
                .or_default()
                .push(capability);
        }
        for observations in indexed.values_mut() {
            observations.sort_by_key(|capability| capability.checked_at_ms);
        }
        let mut effective_capabilities = Vec::new();
        for model in models {
            let model_key = crate::model_id_key(model);
            for upstream in WireApi::ALL_NATIVE {
                if self
                    .credential_protocols
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&upstream))
                {
                    continue;
                }
                let observations = indexed
                    .get(&(model_key.clone(), upstream))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let declaration = if hint == Some(upstream) {
                    Some(CapabilityOrigin::EndpointUrl)
                } else if hint.is_none() && profile.contains(&upstream) {
                    Some(CapabilityOrigin::ServiceProfile)
                } else {
                    None
                };
                let mut merged = declaration
                    .map(|origin| ModelEndpointCapability {
                        model_id: model.clone(),
                        upstream_wire_api: upstream,
                        status: CapabilityStatus::Declared,
                        origin,
                        checked_at_ms: 0,
                        features: BTreeMap::from([(
                            ProtocolFeature::Text,
                            CapabilityStatus::Declared,
                        )]),
                        reasoning_efforts: vec![],
                        token_limits: ModelTokenLimits::default(),
                        service_tiers: None,
                    })
                    .or_else(|| observations.first().map(|capability| (*capability).clone()));
                if let Some(effective_capability) = merged.as_mut() {
                    for observation in observations {
                        effective_capability.merge_observation(observation);
                    }
                }
                effective_capabilities.extend(merged);
            }
        }
        effective_capabilities
    }

    pub fn with_effective_capabilities(&self, base_url: &str, models: &[String]) -> Self {
        Self {
            revision: self.revision,
            capabilities: self.effective_capabilities(base_url, models),
            endpoint_hint: self.pinned_upstream(base_url),
            credential_protocols: self.credential_protocols.clone(),
            group_overrides: self.group_overrides.clone(),
        }
    }

    pub fn models_for(
        &self,
        base_url: &str,
        models: &[String],
        bindings: &[SourceProtocolBinding],
        fallback: WireApi,
        client: Option<WireApi>,
    ) -> Result<Vec<String>> {
        self.models_for_with_catalog(base_url, models, bindings, fallback, client, None)
    }

    pub fn models_for_with_catalog(
        &self,
        base_url: &str,
        models: &[String],
        bindings: &[SourceProtocolBinding],
        fallback: WireApi,
        client: Option<WireApi>,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> Result<Vec<String>> {
        let routes =
            self.resolve_with_catalog(base_url, models, bindings, fallback, reference_catalog)?;
        Ok(crate::sources::models_from_resolved_bindings(
            models, &routes, client,
        ))
    }

    pub fn automatic(base_url: &str) -> Self {
        Self {
            endpoint_hint: endpoint_url_protocol(base_url),
            ..Self::default()
        }
    }

    pub(crate) fn pinned_upstream(&self, base_url: &str) -> Option<WireApi> {
        self.endpoint_hint
            .or_else(|| endpoint_url_protocol(base_url))
    }

    pub fn invalidate(&mut self, base_url: &str) {
        self.revision = self.revision.saturating_add(1);
        self.capabilities.clear();
        self.endpoint_hint = endpoint_url_protocol(base_url);
    }

    pub fn apply_probe(&mut self, revision: u64, observation: ModelEndpointCapability) -> bool {
        if self.revision != revision || observation.origin != CapabilityOrigin::GenerationProbe {
            return false;
        }
        // Inconclusive attempts do not erase earlier generation evidence.
        if observation.status == CapabilityStatus::Unknown {
            return true;
        }
        self.capabilities.retain(|existing| {
            existing.origin != CapabilityOrigin::GenerationProbe
                || existing.upstream_wire_api != observation.upstream_wire_api
                || !existing
                    .model_id
                    .eq_ignore_ascii_case(&observation.model_id)
        });
        self.capabilities.push(observation);
        true
    }

    pub fn merge_catalog(&mut self, observations: Vec<ModelEndpointCapability>) {
        self.capabilities
            .retain(|observation| observation.origin != CapabilityOrigin::Catalog);
        self.capabilities.extend(observations);
    }

    /// Resolve every catalog model without reference metadata. Without a
    /// model group, configured endpoint identity and catalog declarations
    /// select the upstream wire format.
    pub fn resolve(
        &self,
        base_url: &str,
        models: &[String],
        legacy_bindings: &[SourceProtocolBinding],
        fallback_protocol: WireApi,
    ) -> Result<Vec<SourceProtocolBinding>> {
        self.resolve_with_catalog(base_url, models, legacy_bindings, fallback_protocol, None)
    }

    /// Resolve physical upstreams before projecting client APIs. The reference
    /// catalog constrains inference, never an exact declaration or exclusion.
    pub fn resolve_with_catalog(
        &self,
        base_url: &str,
        models: &[String],
        legacy_bindings: &[SourceProtocolBinding],
        fallback_protocol: WireApi,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> Result<Vec<SourceProtocolBinding>> {
        self.resolve_snapshot(
            base_url,
            models,
            legacy_bindings,
            fallback_protocol,
            reference_catalog,
        )
        .bindings
    }

    pub(crate) fn resolve_snapshot(
        &self,
        base_url: &str,
        models: &[String],
        legacy_bindings: &[SourceProtocolBinding],
        fallback_protocol: WireApi,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> SourceProtocolSnapshot {
        let config = self.with_effective_capabilities(base_url, models);
        let mut capabilities_by_model = BTreeMap::<_, Vec<_>>::new();
        let mut unsupported_protocols = BTreeMap::<_, BTreeSet<_>>::new();
        for capability in &config.capabilities {
            if capability.status.available() {
                capabilities_by_model
                    .entry(crate::model_id_key(&capability.model_id))
                    .or_default()
                    .push(capability);
            } else if capability.status == CapabilityStatus::Unsupported {
                unsupported_protocols
                    .entry(crate::model_id_key(&capability.model_id))
                    .or_default()
                    .insert(capability.upstream_wire_api);
            }
        }
        let defaults = SourceProtocolDefaults {
            pinned: self.pinned_upstream(base_url),
            configured: service_protocol(base_url).unwrap_or(fallback_protocol),
            shared_catalog: url::Url::parse(base_url).ok().and_then(|url| {
                super::super::services::Service::from_host(url.host_str()?)?
                    .shared_catalog_protocol(&url)
            }),
        };
        let mut legacy_protocols_by_model = BTreeMap::<_, Vec<_>>::new();
        for binding in legacy_bindings {
            let protocol = binding.upstream_protocol().wire_api();
            for model in &binding.model_ids {
                legacy_protocols_by_model
                    .entry(crate::model_id_key(model))
                    .or_default()
                    .push(protocol);
            }
        }
        let legacy_fallback_protocols = if legacy_bindings.len() == 1 {
            vec![legacy_bindings[0].upstream_protocol().wire_api()]
        } else {
            Vec::new()
        };
        let mut routes = BTreeMap::new();
        let copilot = crate::providers::partner::Provider::Copilot
            .routes()
            .any(|r| r.base_url == base_url.trim_end_matches('/'));
        let mut seen_models = BTreeSet::new();
        for model in models {
            let key = crate::model_id_key(model);
            if !seen_models.insert(key.clone()) {
                continue;
            }
            // Keep old physical endpoints as hints, without retaining their
            // client-protocol restrictions or requiring generation probes.
            let legacy_protocols = legacy_protocols_by_model
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or(&legacy_fallback_protocols);
            let available_capabilities = capabilities_by_model
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let excluded = unsupported_protocols.get(&key);
            let requested = reference_catalog
                .filter(|_| !self.group_overrides.is_empty())
                .and_then(|catalog| {
                    let group = catalog.protocol_group_for(model);
                    self.group_overrides
                        .get(group.as_deref().unwrap_or("other"))
                        .copied()
                });
            let mut supported_protocols = supported_upstream_protocols(
                &defaults,
                requested,
                reference_catalog.and_then(|catalog| catalog.native_protocol_for(model)),
                available_capabilities,
                excluded,
                legacy_protocols,
            );
            if copilot {
                // A model name or a cached binding from an older catalog is
                // not evidence for Responses/Messages on this account.
                let declared = |wire: &WireApi| {
                    available_capabilities.iter().any(|c| {
                        c.upstream_wire_api == *wire
                            && c.origin == CapabilityOrigin::Catalog
                            && c.explicitly_declares_endpoint()
                    })
                };
                if !available_capabilities
                    .iter()
                    .any(|c| declared(&c.upstream_wire_api))
                    && excluded.is_none()
                    && defaults
                        .pinned
                        .is_none_or(|p| p == WireApi::ChatCompletions)
                    && requested.is_none_or(|p| p == WireApi::ChatCompletions)
                {
                    supported_protocols = BTreeSet::from([WireApi::ChatCompletions]);
                } else {
                    supported_protocols.retain(declared);
                }
            }
            if let Some(allowed) = &self.credential_protocols {
                supported_protocols.retain(|wire| allowed.contains(wire));
            }
            for upstream in supported_protocols {
                for client_protocol in WireApi::ALL_NATIVE {
                    if let Some(adapter) = SourceAdapter::between(client_protocol, upstream) {
                        let model_ids = routes
                            .entry((client_protocol, adapter))
                            .or_insert_with(Vec::new);
                        model_ids.push(model.clone());
                    }
                }
            }
        }
        let resolved = routes
            .into_iter()
            .map(|((wire_api, adapter), model_ids)| {
                let legacy = legacy_bindings
                    .iter()
                    .find(|binding| binding.wire_api == wire_api && binding.adapter == adapter);
                SourceProtocolBinding {
                    wire_api,
                    adapter,
                    reasoning_mode: MessagesReasoningMode::default(),
                    cache_write_ttl: legacy
                        .map_or(CacheWriteTtl::Provider, |binding| binding.cache_write_ttl),
                    model_ids,
                }
            })
            .collect::<Vec<_>>();
        let bindings = if resolved.is_empty() {
            Ok(resolved)
        } else {
            crate::normalize_source_protocol_bindings(resolved, fallback_protocol, models)
        };
        // A reader without the reference catalog can validate stored bindings,
        // but cannot dispatch through an unclassified group override.
        let bindings = if reference_catalog.is_none() && !self.group_overrides.is_empty() {
            bindings.map(|_| Vec::new())
        } else {
            bindings
        };
        SourceProtocolSnapshot { config, bindings }
    }
}

struct SourceProtocolDefaults {
    pinned: Option<WireApi>,
    configured: WireApi,
    shared_catalog: Option<WireApi>,
}

fn supported_upstream_protocols(
    defaults: &SourceProtocolDefaults,
    requested: Option<WireApi>,
    manufacturer_default: Option<WireApi>,
    available_capabilities: &[&ModelEndpointCapability],
    unsupported_protocols: Option<&BTreeSet<WireApi>>,
    legacy_protocols: &[WireApi],
) -> BTreeSet<WireApi> {
    let is_unsupported =
        |protocol: &WireApi| unsupported_protocols.is_some_and(|set| set.contains(protocol));
    if let Some(protocol) = defaults.pinned {
        return (!is_unsupported(&protocol) && requested.is_none_or(|wire| wire == protocol))
            .then_some(protocol)
            .into_iter()
            .collect();
    }
    let mut declared = BTreeSet::new();
    let mut inferred = BTreeSet::new();
    for capability in available_capabilities {
        let protocol = capability.upstream_wire_api;
        if is_unsupported(&protocol) {
            continue;
        }
        if capability.explicitly_declares_endpoint() {
            declared.insert(protocol);
        } else {
            inferred.insert(protocol);
        }
    }
    // A manual choice declares intent, not observed support. Neither a conflict
    // nor an explicit exclusion can fall through to a different physical route.
    if let Some(wire) = requested {
        return (!is_unsupported(&wire) && (declared.is_empty() || declared.contains(&wire)))
            .then_some(wire)
            .into_iter()
            .collect();
    }
    if !declared.is_empty() {
        return declared;
    }
    if let Some(protocol) = defaults.shared_catalog {
        // Keep the documented shared endpoint alongside the model's native
        // format when the service has it. Don't project every service endpoint
        // onto an unclassified model or recreate an explicitly rejected route.
        inferred.retain(|wire| Some(*wire) == manufacturer_default);
        if !is_unsupported(&protocol) {
            inferred.insert(protocol);
        }
        return inferred;
    }
    if inferred.is_empty() {
        inferred.extend(
            legacy_protocols
                .iter()
                .copied()
                .filter(|protocol| !is_unsupported(protocol)),
        );
        if inferred.is_empty() && !is_unsupported(&defaults.configured) {
            inferred.insert(defaults.configured);
        }
    }
    // Without a declaration, a host or legacy hint must agree with any known
    // manufacturer default. The model identity alone grants no route.
    if let Some(default) = manufacturer_default {
        inferred.retain(|protocol| *protocol == default);
    }
    inferred
}

/// Field view shared by stored source records.
///
/// Resolution lives here. Each record keeps its own error policy: core
/// `Error`, a display `String`, or an empty fallback are not the same outcome.
pub trait SourceProtocolResolution {
    fn protocol_base_url(&self) -> &str;
    fn protocol_models(&self) -> &[String];
    fn stored_protocol_bindings(&self) -> &[SourceProtocolBinding];
    fn protocol_fallback(&self) -> WireApi;
    fn source_protocol_config(&self) -> &SourceProtocolConfig;

    fn resolved_protocol_snapshot(
        &self,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> SourceProtocolSnapshot {
        self.source_protocol_config().resolve_snapshot(
            self.protocol_base_url(),
            self.protocol_models(),
            self.stored_protocol_bindings(),
            self.protocol_fallback(),
            reference_catalog,
        )
    }

    fn resolved_protocol_bindings(
        &self,
    ) -> std::result::Result<Vec<SourceProtocolBinding>, String> {
        self.resolved_protocol_bindings_with_catalog(None)
    }

    fn resolved_protocol_bindings_with_catalog(
        &self,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> std::result::Result<Vec<SourceProtocolBinding>, String> {
        self.resolved_protocol_snapshot(reference_catalog)
            .bindings
            .map_err(|error| error.to_string())
    }

    fn resolved_models(&self, client: Option<WireApi>) -> std::result::Result<Vec<String>, String> {
        self.resolved_models_with_catalog(client, None)
    }

    fn resolved_models_with_catalog(
        &self,
        client: Option<WireApi>,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> std::result::Result<Vec<String>, String> {
        self.source_protocol_config()
            .models_for_with_catalog(
                self.protocol_base_url(),
                self.protocol_models(),
                self.stored_protocol_bindings(),
                self.protocol_fallback(),
                client,
                reference_catalog,
            )
            .map_err(|error| error.to_string())
    }

    fn resolved_supports_wire_api(&self, wire_api: WireApi) -> std::result::Result<bool, String> {
        self.resolved_models(Some(wire_api))
            .map(|models| !models.is_empty())
    }

    fn resolved_supports_any(
        &self,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> std::result::Result<bool, String> {
        self.resolved_protocol_bindings_with_catalog(reference_catalog)
            .map(|bindings| bindings.iter().any(|binding| !binding.model_ids.is_empty()))
    }
}
