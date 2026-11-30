use serde_json::{Map, Value, json};
use zenith_relay_core::{
    CapabilityStatus, ModelEndpointCapability, ProtocolFeature, WireApi,
    model_metadata::{ModelCapabilities, ModelMetadataCatalog},
    protocol::{ModelProtocolRoute, ModelSummary},
};

fn capability_config(
    id: &str,
    capabilities: &ModelCapabilities,
    levels: &[String],
    protocol: WireApi,
    route_allows_images: bool,
) -> Value {
    let images = route_allows_images && capabilities.attachment != Some(false);
    let input = capabilities
        .input_modalities
        .iter()
        .filter(|mode| images || !mode.eq_ignore_ascii_case("image"))
        .collect::<Vec<_>>();
    let mut capability_json = json!({
        "name": id,
        "capabilities": {
            "reasoning": reasoning_config(capabilities.reasoning == Some(true), levels, protocol),
            "tools": capabilities.tool_call == Some(true),
            "input": input,
            "output": capabilities.output_modalities,
        },
    });
    if let Some(temperature) = capabilities.temperature {
        capability_json["capabilities"]["temperature"] = temperature.into();
    }
    if let (Some(context_limit), Some(output_limit)) =
        (capabilities.context_limit, capabilities.output_limit)
    {
        capability_json["limit"] =
            json!({"context": context_limit, "output": output_limit.min(context_limit)});
        if let Some(input) = capabilities.input_limit {
            capability_json["limit"]["input"] = json!(input.min(context_limit));
        }
    }
    capability_json
}

fn reasoning_config(supported: bool, levels: &[String], protocol: WireApi) -> Value {
    let mut reasoning = json!({"supported": supported});
    if !supported {
        return reasoning;
    }
    let efforts = levels
        .iter()
        .filter(|level| match protocol {
            WireApi::Messages => matches!(
                level.as_str(),
                "none" | "low" | "medium" | "high" | "xhigh" | "max"
            ),
            WireApi::Gemini => matches!(level.as_str(), "minimal" | "low" | "medium" | "high"),
            _ => level.as_str() != "default",
        })
        .collect::<Vec<_>>();
    // Gemini's "none" uses a zero budget, not a thinking level. An explicit
    // empty effort list keeps the toggle from also generating "thinking".
    let gemini_off = protocol == WireApi::Gemini && levels.iter().any(|level| level == "none");
    if gemini_off {
        reasoning["toggle"] = true.into();
    }
    if gemini_off || !efforts.is_empty() {
        reasoning["effort"] = json!(efforts);
    }
    reasoning
}

pub(super) fn model_config_for_protocol(
    models: &[ModelSummary],
    protocol: WireApi,
) -> Map<String, Value> {
    models
        .iter()
        .filter_map(|model| {
            let mut capabilities = model.catalog_capabilities.clone().unwrap_or_else(|| {
                if model.catalog_input_modalities.is_empty() && model.catalog_provider.is_none() {
                    ModelCapabilities::unknown_model()
                } else {
                    ModelCapabilities {
                        reasoning: model.catalog_reasoning,
                        tool_call: model.catalog_tool_call,
                        attachment: model.catalog_attachment,
                        input_modalities: model.catalog_input_modalities.clone(),
                        output_modalities: model.catalog_output_modalities.clone(),
                        context_limit: model.catalog_context_limit,
                        input_limit: model.catalog_input_limit,
                        output_limit: model.catalog_output_limit,
                        ..ModelCapabilities::default()
                    }
                }
            });
            if model.context_configurable {
                capabilities.context_limit =
                    zenith_relay_core::catalog::context_policy::context_window_tokens(
                        model.context_policy,
                        model
                            .context_windows
                            .and_then(|windows| windows.default_tokens),
                        model
                            .context_windows
                            .map_or(capabilities.context_limit, |windows| windows.maximum_tokens),
                    );
            }
            let capabilities = ModelProtocolRoute::capabilities_for_client(
                &model.protocol_routes,
                protocol,
                &capabilities,
            )?;
            let levels = capabilities
                .reasoning_effort_levels
                .iter()
                .filter(|level| {
                    !model.reasoning_configurable || model.reasoning_allowed_levels.contains(level)
                })
                .cloned()
                .collect::<Vec<_>>();
            let images = model.protocol_routes.iter().any(|route| {
                route.client_wire_api == protocol
                    && super::protocols::supports_streaming(route)
                    && route.features.get(&ProtocolFeature::Images)
                        != Some(&CapabilityStatus::Unsupported)
            });
            Some((
                model.id.clone(),
                capability_config(&model.id, &capabilities, &levels, protocol, images),
            ))
        })
        .collect()
}

pub(super) fn model_config_ids(
    models: &[String],
    metadata: &ModelMetadataCatalog,
    protocol: WireApi,
    endpoint_capabilities: &[ModelEndpointCapability],
) -> Map<String, Value> {
    models
        .iter()
        .filter(|model| !model.trim().is_empty())
        .filter_map(|model| {
            let endpoint = source_model_endpoint(model, protocol, endpoint_capabilities);
            let capabilities = metadata.capabilities_for(model).for_route(endpoint);
            if capabilities.streaming == Some(false) {
                return None;
            }
            let images = capabilities
                .protocol_features_for_route(endpoint)
                .get(&ProtocolFeature::Images)
                != Some(&CapabilityStatus::Unsupported);
            let configured = capability_config(
                model,
                &capabilities,
                &capabilities.reasoning_effort_levels,
                protocol,
                images,
            );
            Some((model.clone(), configured))
        })
        .collect()
}

pub(super) fn source_model_endpoint<'a>(
    model: &str,
    protocol: WireApi,
    endpoint_capabilities: &'a [ModelEndpointCapability],
) -> Option<&'a ModelEndpointCapability> {
    let model = zenith_relay_core::model_id_key(model);
    endpoint_capabilities.iter().find(|endpoint| {
        endpoint.upstream_wire_api == protocol
            && zenith_relay_core::model_id_key(&endpoint.model_id) == model
    })
}
