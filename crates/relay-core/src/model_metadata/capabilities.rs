use super::ModelCapabilities;
use crate::{CapabilityStatus, ModelEndpointCapability, ModelTokenLimits, ProtocolFeature};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Model controls and protocol evidence for the same route scope.
pub struct RouteCapabilityProjection {
    pub capabilities: ModelCapabilities,
    pub features: BTreeMap<ProtocolFeature, CapabilityStatus>,
}

impl RouteCapabilityProjection {
    pub fn is_unsupported(&self, feature: ProtocolFeature) -> bool {
        self.features.get(&feature) == Some(&CapabilityStatus::Unsupported)
    }
}

impl ModelCapabilities {
    pub fn unknown_model() -> Self {
        Self {
            input_modalities: vec!["text".into()],
            output_modalities: vec!["text".into()],
            ..Self::default()
        }
    }

    /// Supply the text baseline without guessing optional capabilities.
    pub fn with_defaults(mut self) -> Self {
        if self.attachment.is_none()
            && self
                .input_modalities
                .iter()
                .any(|modality| modality == "image")
        {
            self.attachment = Some(true);
        }
        if self.input_modalities.is_empty() {
            self.input_modalities.push("text".into());
        }
        if self.output_modalities.is_empty() {
            self.output_modalities.push("text".into());
        }
        self.reasoning_effort_levels =
            crate::canonicalize_reasoning_levels(self.reasoning_effort_levels);
        if self.reasoning_mandatory == Some(true) {
            self.reasoning_effort_levels.retain(|level| level != "none");
        }
        self.default_reasoning_effort = self
            .default_reasoning_effort
            .as_deref()
            .map(crate::catalog::canonical_reasoning_level);
        if self.reasoning == Some(false) {
            self.reasoning_effort_levels.clear();
        } else if !self.reasoning_effort_levels.is_empty() {
            self.reasoning = Some(true);
        }
        if !self
            .default_reasoning_effort
            .as_ref()
            .is_some_and(|level| self.reasoning_effort_levels.contains(level))
        {
            self.default_reasoning_effort = self
                .reasoning_effort_levels
                .iter()
                .find(|level| level.as_str() == "medium")
                .or_else(|| self.reasoning_effort_levels.first())
                .cloned();
        }
        self
    }

    pub fn token_limits(&self) -> ModelTokenLimits {
        ModelTokenLimits {
            context: self.context_limit,
            input: self.input_limit,
            output: self.output_limit,
        }
    }

    pub fn protocol_features(&self) -> BTreeMap<ProtocolFeature, CapabilityStatus> {
        let capability_status = |capability_flag| match capability_flag {
            Some(true) => CapabilityStatus::Declared,
            Some(false) => CapabilityStatus::Unsupported,
            None => CapabilityStatus::Unknown,
        };
        BTreeMap::from([
            (ProtocolFeature::Text, CapabilityStatus::Declared),
            (
                ProtocolFeature::Streaming,
                capability_status(self.streaming),
            ),
            (ProtocolFeature::Images, capability_status(self.attachment)),
            (ProtocolFeature::OtherModalities, CapabilityStatus::Unknown),
            (
                ProtocolFeature::FunctionTools,
                capability_status(self.tool_call),
            ),
            (
                ProtocolFeature::ToolChoice,
                capability_status(self.tool_choice),
            ),
            (
                ProtocolFeature::StructuredOutput,
                capability_status(self.structured_output),
            ),
            (
                ProtocolFeature::Reasoning,
                capability_status(self.reasoning),
            ),
            (
                ProtocolFeature::InterleavedSystem,
                capability_status(self.interleaved_system),
            ),
        ])
    }

    /// Resolve the capabilities that are safe to use for one selected route.
    ///
    /// Reference metadata describes the model family, while the route record
    /// describes the exact upstream protocol exposed by a source. Explicit
    /// unsupported evidence from either layer is a hard deny. Route evidence
    /// may fill an unknown reference field, but it cannot turn a reference
    /// exclusion into support.
    pub fn protocol_features_for_route(
        &self,
        route: Option<&ModelEndpointCapability>,
    ) -> BTreeMap<ProtocolFeature, CapabilityStatus> {
        let Some(route) = route else {
            return self.protocol_features();
        };
        if route.status == CapabilityStatus::Unsupported {
            return ProtocolFeature::ALL
                .into_iter()
                .map(|feature| (feature, CapabilityStatus::Unsupported))
                .collect();
        }

        self.merge_protocol_features(&route.features)
    }

    fn merge_protocol_features(
        &self,
        route_features: &BTreeMap<ProtocolFeature, CapabilityStatus>,
    ) -> BTreeMap<ProtocolFeature, CapabilityStatus> {
        let mut features = self.protocol_features();
        for feature in ProtocolFeature::ALL {
            let reference = features.entry(feature).or_default();
            let route = route_features.get(&feature).copied().unwrap_or_default();
            *reference = merge_route_capability_status(*reference, route);
        }
        features
    }

    pub fn for_route(&self, route: Option<&ModelEndpointCapability>) -> Self {
        self.project_route(route).capabilities
    }

    /// Project the exact endpoint's controls, feature evidence and limits.
    pub fn project_route(
        &self,
        route: Option<&ModelEndpointCapability>,
    ) -> RouteCapabilityProjection {
        let mut capabilities = self.clone().with_defaults();
        let features = capabilities.protocol_features_for_route(route);
        capabilities.messages_tool_references = route.is_some_and(|endpoint| {
            endpoint.upstream_wire_api == crate::WireApi::Messages
                && endpoint.status.available()
                && endpoint.origin != crate::CapabilityOrigin::GenerationProbe
                && endpoint.features.get(&ProtocolFeature::ToolReferences)
                    == Some(&CapabilityStatus::Confirmed)
                && features.get(&ProtocolFeature::FunctionTools)
                    != Some(&CapabilityStatus::Unsupported)
        });
        if let Some(route) = route {
            let levels = crate::canonicalize_reasoning_levels(&route.reasoning_efforts);
            // No endpoint effort list leaves the reference levels in charge.
            if !levels.is_empty() {
                capabilities.constrain_reasoning_efforts(levels);
            }
            route.token_limits.constrain(&mut capabilities);
            // A refreshed endpoint can lower its output limit after the profile was saved.
            if let Some(tokens) = capabilities.profile_budget_tokens
                && !super::rules::BudgetOptions::new(&capabilities, None)
                    .allows(route.upstream_wire_api, tokens)
            {
                capabilities.profile_budget_tokens = None;
            }
        }
        capabilities.finish_route_projection(features)
    }

    /// Apply already-resolved alternatives without treating an empty effort
    /// intersection as missing evidence or synthesizing an endpoint record.
    pub(crate) fn project_resolved_route(
        &self,
        features: &BTreeMap<ProtocolFeature, CapabilityStatus>,
        efforts: Vec<String>,
        token_limits: ModelTokenLimits,
    ) -> RouteCapabilityProjection {
        let mut capabilities = self.clone().with_defaults();
        capabilities.messages_tool_references = false;
        let features = capabilities.merge_protocol_features(features);
        capabilities.constrain_reasoning_efforts(crate::canonicalize_reasoning_levels(efforts));
        token_limits.constrain(&mut capabilities);
        capabilities.finish_route_projection(features)
    }

    fn constrain_reasoning_efforts(&mut self, mut levels: Vec<String>) {
        if self.reasoning_mandatory == Some(true) {
            levels.retain(|level| level != "none");
        }
        if !self.reasoning_effort_levels.is_empty() {
            levels.retain(|level| self.reasoning_effort_levels.contains(level));
            self.reasoning_effort_conflict |= levels.is_empty();
        }
        self.reasoning_effort_levels = levels;
    }

    fn finish_route_projection(
        mut self,
        mut features: BTreeMap<ProtocolFeature, CapabilityStatus>,
    ) -> RouteCapabilityProjection {
        let flag = |feature| match features.get(&feature) {
            Some(CapabilityStatus::Declared | CapabilityStatus::Confirmed) => Some(true),
            Some(CapabilityStatus::Unsupported) => Some(false),
            _ => None,
        };
        self.tool_call = flag(ProtocolFeature::FunctionTools);
        self.tool_choice = flag(ProtocolFeature::ToolChoice);
        self.structured_output = flag(ProtocolFeature::StructuredOutput);
        self.streaming = flag(ProtocolFeature::Streaming);
        self.reasoning = flag(ProtocolFeature::Reasoning);
        self.interleaved_system = flag(ProtocolFeature::InterleavedSystem);
        if flag(ProtocolFeature::OtherModalities) == Some(false) {
            let images = flag(ProtocolFeature::Images) == Some(true);
            self.restrict_media(images);
            self.attachment = Some(images);
        }
        if self.tool_call == Some(false) {
            self.parallel_tool_call = Some(false);
        }
        if self.reasoning == Some(false) {
            self.reasoning_effort_levels.clear();
            self.reasoning_effort_conflict = false;
        } else if self.reasoning_effort_conflict {
            self.reasoning_effort_levels.clear();
        } else if !self.reasoning_effort_levels.is_empty() {
            self.reasoning = Some(true);
            if features.get(&ProtocolFeature::Reasoning) == Some(&CapabilityStatus::Unknown) {
                features.insert(ProtocolFeature::Reasoning, CapabilityStatus::Declared);
            }
        }
        self.default_reasoning_effort = self
            .default_reasoning_effort
            .take()
            .filter(|default| self.reasoning_effort_levels.contains(default));
        RouteCapabilityProjection {
            capabilities: self,
            features,
        }
    }

    /// A text route can narrow the reference, never add a new modality to it.
    pub(crate) fn restrict_media(&mut self, images: bool) {
        self.input_modalities
            .retain(|mode| mode == "text" || (images && mode == "image"));
        self.output_modalities.retain(|mode| mode == "text");
    }

    /// Project reference semantics while retaining the owning account's Codex
    /// context policy. A reference maximum is not a native conversation window.
    pub fn apply_to_native_codex(&self, catalog_entry: &mut Value) {
        let context_fields = [
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "effective_context_window_percent",
        ];
        let context = context_fields
            .iter()
            .filter_map(|field| {
                catalog_entry
                    .get(*field)
                    .map(|value| ((*field).to_string(), value.clone()))
            })
            .collect::<Vec<_>>();
        let native_parallel = catalog_entry
            .get("supports_parallel_tool_calls")
            .and_then(Value::as_bool);
        self.apply_to_codex(catalog_entry);
        if let Some(object) = catalog_entry.as_object_mut() {
            object.extend(context);
            // Relay catalogs select full Responses. An upstream preference for
            // Lite does not restrict that transport. Parallel support still
            // needs its own native evidence and obeys reference exclusions.
            object.insert(
                "supports_parallel_tool_calls".into(),
                json!(
                    native_parallel == Some(true)
                        && self.parallel_tool_call != Some(false)
                        && self.tool_call != Some(false)
                ),
            );
        }
    }

    /// Replace model capability fields, including stale fields from provider
    /// templates. Routing IDs and native transport settings are left intact.
    pub fn apply_to_codex(&self, catalog_entry: &mut Value) {
        let Some(catalog_object) = catalog_entry.as_object_mut() else {
            return;
        };
        // The projected row is served by Relay's API. The account's flag for
        // its vendor API does not describe this pool endpoint or its key scope.
        catalog_object.insert("supported_in_api".into(), json!(true));
        for field in [
            "default_reasoning_level",
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "effective_context_window_percent",
            "additional_speed_tiers",
            "service_tiers",
            "default_service_tier",
            "default_verbosity",
        ] {
            catalog_object.remove(field);
        }
        // The Codex catalog schema accepts text/image/audio, not models.dev's
        // video/pdf inputs. Keep the full set in management/OpenCode, but do
        // not make an otherwise usable text model disappear from this client.
        let input_modalities = self
            .input_modalities
            .iter()
            .filter(|modality| matches!(modality.as_str(), "text" | "image" | "audio"))
            .collect::<Vec<_>>();
        catalog_object.insert("input_modalities".into(), json!(input_modalities));
        catalog_object.insert("output_modalities".into(), json!(self.output_modalities));
        catalog_object.insert(
            "supports_parallel_tool_calls".into(),
            json!(self.parallel_tool_call == Some(true) && self.tool_call != Some(false)),
        );
        catalog_object.insert("supports_search_tool".into(), json!(false));
        catalog_object.insert("supports_image_detail_original".into(), json!(false));
        catalog_object.insert("supports_reasoning_summaries".into(), json!(false));
        catalog_object.insert("supports_reasoning_summary_parameter".into(), json!(false));
        catalog_object.insert("default_reasoning_summary".into(), json!("none"));
        catalog_object.insert("support_verbosity".into(), json!(false));
        catalog_object.insert("default_verbosity".into(), Value::Null);
        catalog_object.insert("experimental_supported_tools".into(), json!([]));
        // A boolean reasoning capability is not an enum. Do not invent
        // effort levels when registries only say that reasoning exists.
        let levels = if self.reasoning == Some(false) {
            Vec::new()
        } else {
            crate::canonicalize_reasoning_levels(&self.reasoning_effort_levels)
        };
        catalog_object.insert(
            "supported_reasoning_levels".into(),
            json!(
                levels
                    .iter()
                    .map(|level| json!({"effort":level, "description":level}))
                    .collect::<Vec<_>>()
            ),
        );
        if let Some(default) = self
            .default_reasoning_effort
            .as_ref()
            .filter(|default| levels.iter().any(|level| level == *default))
        {
            catalog_object.insert("default_reasoning_level".into(), json!(default));
        }
        // Context is a client policy, projected separately: native cards use
        // apply_to_native_codex; API cards publish their reference limit after
        // this call.
    }
}

fn merge_route_capability_status(
    reference: crate::CapabilityStatus,
    route: crate::CapabilityStatus,
) -> crate::CapabilityStatus {
    use crate::CapabilityStatus;
    if reference == CapabilityStatus::Unsupported || route == CapabilityStatus::Unsupported {
        return CapabilityStatus::Unsupported;
    }
    if reference == CapabilityStatus::Confirmed || route == CapabilityStatus::Confirmed {
        return CapabilityStatus::Confirmed;
    }
    if reference == CapabilityStatus::Declared || route == CapabilityStatus::Declared {
        return CapabilityStatus::Declared;
    }
    CapabilityStatus::Unknown
}

#[cfg(test)]
mod route_projection_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_metadata::ModelMetadataCatalog;

    #[test]
    fn parallel_projection_requires_its_own_capability() {
        for tool_call in [None, Some(false), Some(true)] {
            for parallel in [None, Some(false), Some(true)] {
                let capabilities = ModelCapabilities {
                    tool_call,
                    parallel_tool_call: parallel,
                    ..ModelCapabilities::unknown_model()
                };
                let mut entry = crate::routed_codex_catalog_entry(None, "synthetic", 0, None);
                capabilities.apply_to_codex(&mut entry);
                assert_eq!(
                    entry["supports_parallel_tool_calls"],
                    parallel == Some(true) && tool_call != Some(false)
                );
                for native_parallel in [false, true] {
                    for lite in [false, true] {
                        entry["supports_parallel_tool_calls"] = json!(native_parallel);
                        entry["use_responses_lite"] = json!(lite);
                        capabilities.apply_to_native_codex(&mut entry);
                        assert_eq!(
                            entry["supports_parallel_tool_calls"],
                            native_parallel && parallel != Some(false) && tool_call != Some(false)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn defaults_fill_missing_fields_without_undoing_reference_exclusions() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            r#"{
            "vendor/text-only":{"attachment":false,"tool_call":false,"reasoning":false}
        }"#,
        )
        .unwrap();
        let known = catalog.capabilities_for("text-only");
        assert_eq!(known.input_modalities, ["text"]);
        assert_eq!(known.tool_call, Some(false));
        assert_eq!(known.structured_output, None);
        assert!(known.reasoning_effort_levels.is_empty());
        assert_eq!(known.context_limit, None);
        let unknown = catalog.capabilities_for("new-model");
        assert_eq!(unknown.input_modalities, ["text"]);
        assert_eq!(unknown.attachment, None);
        assert_eq!(unknown.tool_call, None);
        assert_eq!(unknown.context_limit, None);
    }

    #[test]
    fn client_projection_does_not_drop_a_model_with_video_or_pdf_inputs() {
        let capabilities = ModelCapabilities {
            input_modalities: vec!["text".into(), "image".into(), "video".into(), "pdf".into()],
            output_modalities: vec!["text".into()],
            ..ModelCapabilities::default()
        };
        let mut catalog_entry = crate::routed_codex_catalog_entry(None, "multimodal", 1000, None);
        capabilities.apply_to_codex(&mut catalog_entry);
        assert_eq!(catalog_entry["input_modalities"], json!(["text", "image"]));
        assert!(crate::codex_catalog_entry_is_compatible(&catalog_entry));
        assert_eq!(capabilities.input_modalities.len(), 4);
    }

    #[test]
    fn exact_model_catalog_overrides_conflicting_provider_metadata() {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            r#"{
            "test/astra":{"modalities":{"input":["text"],"output":["text"]},
                "reasoning":true,"reasoning_effort_levels":["low","high"],
                "limit":{"context":123456},"tool_call":true}
        }"#,
        )
        .unwrap();
        let mut catalog_entry = crate::routed_codex_catalog_entry(None, "astra", 1000, None);
        catalog_entry["input_modalities"] = json!(["text", "image"]);
        catalog_entry["context_window"] = json!(999999);
        catalog.apply_codex_capabilities("astra", &mut catalog_entry);
        assert_eq!(catalog_entry["input_modalities"], json!(["text"]));
        assert!(catalog_entry.get("context_window").is_none());
        assert_eq!(
            catalog_entry["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(crate::codex_catalog_entry_is_compatible(&catalog_entry));
        catalog.apply_codex_capabilities("astra-other", &mut catalog_entry);
        assert_eq!(catalog_entry["input_modalities"], json!(["text"]));
        assert_eq!(catalog_entry["supported_reasoning_levels"], json!([]));
        assert_eq!(catalog_entry["supports_parallel_tool_calls"], false);
        assert!(catalog_entry.get("context_window").is_none());
        assert!(crate::codex_catalog_entry_is_compatible(&catalog_entry));
    }

    #[test]
    fn route_evidence_narrows_reference_features_and_reasoning_levels() {
        let reference = ModelCapabilities {
            reasoning: Some(true),
            reasoning_effort_levels: vec!["low".into(), "high".into()],
            tool_call: Some(false),
            ..ModelCapabilities::default()
        };
        let route = crate::ModelEndpointCapability {
            model_id: "claude-sonnet".into(),
            upstream_wire_api: crate::WireApi::Messages,
            status: crate::CapabilityStatus::Declared,
            origin: crate::CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: std::collections::BTreeMap::from([
                (
                    crate::ProtocolFeature::FunctionTools,
                    crate::CapabilityStatus::Declared,
                ),
                (
                    crate::ProtocolFeature::Reasoning,
                    crate::CapabilityStatus::Declared,
                ),
            ]),
            reasoning_efforts: vec!["low".into(), "max".into()],
            token_limits: Default::default(),
            service_tiers: None,
        };
        let features = reference.protocol_features_for_route(Some(&route));
        assert_eq!(
            features.get(&crate::ProtocolFeature::FunctionTools),
            Some(&crate::CapabilityStatus::Unsupported)
        );
        assert_eq!(
            features.get(&crate::ProtocolFeature::Reasoning),
            Some(&crate::CapabilityStatus::Declared)
        );
        assert_eq!(
            reference.for_route(Some(&route)).reasoning_effort_levels,
            ["low"]
        );
    }

    #[test]
    fn interleaved_system_evidence_keeps_unknowns_and_both_sources_of_exclusion() {
        use crate::{CapabilityStatus, ModelEndpointCapability, ProtocolFeature};
        for reference in [None, Some(false), Some(true)] {
            let capabilities = ModelCapabilities {
                interleaved_system: reference,
                ..Default::default()
            };
            assert_eq!(capabilities.for_route(None).interleaved_system, reference);
            for status in [
                CapabilityStatus::Unknown,
                CapabilityStatus::Declared,
                CapabilityStatus::Confirmed,
                CapabilityStatus::Unsupported,
            ] {
                let mut route: ModelEndpointCapability = serde_json::from_value(json!({
                    "modelId":"synthetic-model", "upstreamWireApi":"messages",
                    "status":"declared", "origin":"manual", "checkedAtMs":1
                }))
                .unwrap();
                route
                    .features
                    .insert(ProtocolFeature::InterleavedSystem, status);
                let expected =
                    if reference == Some(false) || status == CapabilityStatus::Unsupported {
                        Some(false)
                    } else if reference == Some(true) || status.available() {
                        Some(true)
                    } else {
                        None
                    };
                let encoded = serde_json::to_value(&route).unwrap();
                let restored: ModelEndpointCapability = serde_json::from_value(encoded).unwrap();
                assert_eq!(
                    capabilities.for_route(Some(&restored)).interleaved_system,
                    expected
                );
                route.status = CapabilityStatus::Unsupported;
                assert_eq!(
                    capabilities.for_route(Some(&route)).interleaved_system,
                    Some(false)
                );
            }
        }
    }

    #[test]
    fn explicit_route_exclusion_overrides_optimistic_unknown_baseline() {
        let route = crate::ModelEndpointCapability {
            model_id: "gemini-flash".into(),
            upstream_wire_api: crate::WireApi::Gemini,
            status: crate::CapabilityStatus::Declared,
            origin: crate::CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: std::collections::BTreeMap::from([(
                crate::ProtocolFeature::Images,
                crate::CapabilityStatus::Unsupported,
            )]),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        };
        let features = ModelCapabilities::default().protocol_features_for_route(Some(&route));
        assert_eq!(
            features.get(&crate::ProtocolFeature::Images),
            Some(&crate::CapabilityStatus::Unsupported)
        );
    }

    #[test]
    fn disjoint_route_efforts_are_a_conflict_not_disabled_reasoning() {
        let reference = ModelCapabilities {
            reasoning: Some(true),
            reasoning_effort_levels: vec!["low".into()],
            default_reasoning_effort: Some("low".into()),
            ..Default::default()
        };
        let mut route: crate::ModelEndpointCapability = serde_json::from_value(json!({
            "modelId":"synthetic-model", "upstreamWireApi":"responses",
            "status":"declared", "origin":"catalog", "checkedAtMs":1,
            "reasoningEfforts":["high"]
        }))
        .unwrap();
        let effective = reference.for_route(Some(&route));
        assert_eq!(effective.reasoning, Some(true));
        assert!(effective.reasoning_effort_conflict);
        assert!(effective.reasoning_effort_levels.is_empty());
        assert_eq!(effective.default_reasoning_effort, None);
        // Reprojection and default filling must not turn a conflict into unknown
        // support or invent a fallback effort.
        assert!(effective.for_route(Some(&route)).reasoning_effort_conflict);
        assert_eq!(effective.clone().with_defaults(), effective);
        route.features.insert(
            crate::ProtocolFeature::Reasoning,
            crate::CapabilityStatus::Unsupported,
        );
        let denied = reference.for_route(Some(&route));
        assert_eq!(denied.reasoning, Some(false));
        assert!(!denied.reasoning_effort_conflict);
    }

    #[test]
    fn explicit_reference_reasoning_exclusion_cannot_be_revived_by_route_levels() {
        let reference = ModelCapabilities {
            reasoning: Some(false),
            reasoning_effort_levels: vec!["low".into(), "high".into()],
            ..ModelCapabilities::default()
        };
        let route = crate::ModelEndpointCapability {
            model_id: "text-model".into(),
            upstream_wire_api: crate::WireApi::Messages,
            status: crate::CapabilityStatus::Declared,
            origin: crate::CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: std::collections::BTreeMap::from([(
                crate::ProtocolFeature::Reasoning,
                crate::CapabilityStatus::Declared,
            )]),
            reasoning_efforts: vec!["low".into(), "high".into()],
            token_limits: Default::default(),
            service_tiers: None,
        };
        assert!(
            reference
                .for_route(Some(&route))
                .reasoning_effort_levels
                .is_empty()
        );
    }
}
