use super::endpoint_type;
use super::*;

// This extension describes one specific HTTP endpoint. Never project flags
// across a list of protocols or infer them from a vendor's `capabilities`.
fn hosted_http_profile(model: &Value) -> Option<&[Value]> {
    let [endpoint] = model
        .get("supported_endpoint_types")?
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let wire = model
        .get("wire_api")
        .map_or(Some("responses"), Value::as_str)?;
    let [output] = model.pointer("/formats/output")?.as_array()?.as_slice() else {
        return None;
    };
    let inputs = model.pointer("/formats/input")?.as_array()?;
    if model["object"] != "model"
        || endpoint != wire
        || output != "text"
        || !inputs.iter().any(|v| v == "text")
    {
        return None;
    }
    Some(model.get("relay_http_features")?.as_array()?.as_slice())
}

fn http_features(
    model: &Value,
    wire: WireApi,
    list: &[Value],
) -> BTreeMap<ProtocolFeature, CapabilityStatus> {
    use CapabilityStatus::{Declared, Unsupported};
    use ProtocolFeature::{
        FunctionTools, Images, OtherModalities, Reasoning, StructuredOutput, ToolChoice,
    };
    let enables = |name: &str| wire == WireApi::Responses && list.iter().any(|v| v == name);
    let status = |enabled| if enabled { Declared } else { Unsupported };
    let images = enables("images")
        && model
            .pointer("/formats/input")
            .and_then(Value::as_array)
            .is_some_and(|input| input.iter().any(|v| v == "image"));
    let mut features = BTreeMap::from([
        (Images, status(images)),
        (OtherModalities, Unsupported),
        (FunctionTools, status(enables("function_tools"))),
        (
            ToolChoice,
            status(enables("function_tools") && enables("tool_choice")),
        ),
        (StructuredOutput, Unsupported),
    ]);
    if wire == WireApi::Responses {
        features.insert(Reasoning, status(enables("reasoning")));
    }
    features
}

pub(crate) fn catalog_capabilities(
    catalog_response: &Value,
    checked_at_ms: u64,
) -> Vec<ModelEndpointCapability> {
    let Some(models) = catalog_response
        .get("data")
        .or_else(|| catalog_response.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut capabilities = Vec::new();
    for model in models {
        let Some(id) = model
            .get("id")
            .or_else(|| model.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let model_id = id.strip_prefix("models/").unwrap_or(id).trim();
        if model_id.is_empty() {
            continue;
        }
        let explicit_endpoints = model
            .get("supported_endpoint_types")
            .or_else(|| model.get("supportedEndpointTypes"))
            .or_else(|| model.get("supported_endpoints"));
        let generation_methods = model.get("supportedGenerationMethods");
        let endpoints = explicit_endpoints
            .or(generation_methods)
            .or_else(|| model.get("endpoints"))
            .and_then(Value::as_array);
        let mut protocols = Vec::new();
        for endpoint in endpoints
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(endpoint_type)
        {
            if !protocols.contains(&endpoint) {
                protocols.push(endpoint);
            }
        }
        let hosted = hosted_http_profile(model);
        let advertised_protocols: &[WireApi] =
            if explicit_endpoints.is_none() && generation_methods.is_some() {
                &[WireApi::Gemini]
            } else if protocols.contains(&WireApi::GeminiInteractions) || hosted.is_some() {
                &WireApi::ALL_NATIVE
            } else {
                &WireApi::ALL
            };
        let declared_service_tiers = model
            .get("service_tiers")
            .and_then(Value::as_array)
            .or_else(|| {
                model
                    .get("supported_service_tiers")
                    .and_then(Value::as_array)
            })
            .map(|_| crate::catalog::reference_service_tiers(model));
        let token_limits = ModelTokenLimits::from_catalog(model);
        for &upstream_wire_api in advertised_protocols {
            let status = if endpoints.is_none() {
                CapabilityStatus::Unknown
            } else if protocols.contains(&upstream_wire_api) {
                CapabilityStatus::Declared
            } else {
                CapabilityStatus::Unsupported
            };
            // Numeric limits and feature flags alone cannot establish an endpoint.
            if endpoints.is_none() && declared_service_tiers.is_none() && token_limits.is_empty() {
                continue;
            }
            capabilities.push(ModelEndpointCapability {
                model_id: model_id.to_owned(),
                upstream_wire_api,
                status,
                origin: CapabilityOrigin::Catalog,
                checked_at_ms,
                features: hosted
                    .filter(|_| status == CapabilityStatus::Declared)
                    .map(|list| http_features(model, upstream_wire_api, list))
                    .unwrap_or_default(),
                reasoning_efforts: Vec::new(),
                token_limits,
                service_tiers: declared_service_tiers.clone(),
            });
        }
    }
    capabilities
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_metadata::ModelCapabilities;
    use serde_json::json;

    #[test]
    fn hosted_http_profile_is_scoped_to_the_key_model_and_transport() {
        let rows = catalog_capabilities(
            &json!({"data":[
                {"id":"vision","object":"model","supported_endpoint_types":["responses"],"service_tiers":[],
                 "formats":{"input":["text","image"],"output":["text"]},
                 "relay_http_features":["images","function_tools","reasoning"],"max_output_tokens":700},
                {"id":"plain","object":"model","supported_endpoint_types":["responses"],"relay_http_features":[],
                 "formats":{"input":["text"],"output":["text"]},
                 "websocket":[{"features":["function_tools","reasoning"]}]}
            ]}),
            1,
        );
        let route = |id: &str| {
            rows.iter()
                .find(|row| row.model_id == id && row.status.available())
                .unwrap()
        };
        let reference = ModelCapabilities {
            input_modalities: vec!["text".into(), "image".into(), "pdf".into(), "audio".into()],
            output_modalities: vec!["text".into(), "audio".into()],
            tool_call: Some(true),
            reasoning: Some(true),
            ..Default::default()
        };
        let plain = reference.for_route(Some(route("plain")));
        assert_eq!(plain.input_modalities, ["text"]);
        assert_eq!(plain.tool_call, Some(false));
        assert_eq!(plain.reasoning, Some(false));
        let vision = reference.for_route(Some(route("vision")));
        assert_eq!(vision.input_modalities, ["text", "image"]);
        assert_eq!(vision.output_modalities, ["text"]);
        assert_eq!(vision.tool_call, Some(true));
        assert_eq!(vision.tool_choice, Some(false));
        assert_eq!(vision.output_limit, Some(700));
        assert_eq!(route("vision").service_tiers, Some(vec![]));
        assert_eq!(rows.iter().filter(|row| row.status.available()).count(), 2);
        let denied = ModelCapabilities {
            tool_call: Some(false),
            ..reference
        };
        assert_eq!(
            denied.for_route(Some(route("vision"))).tool_call,
            Some(false)
        );
    }

    #[test]
    fn incomplete_or_ambiguous_profiles_cannot_declare_route_features() {
        let rows = catalog_capabilities(
            &json!({"data":[
                {"id":"generic","supported_endpoint_types":["responses"],"relay_http_features":["function_tools"]},
                {"id":"multi","object":"model","supported_endpoint_types":["responses","messages"],
                 "formats":{"input":["text","image"],"output":["text"]},"relay_http_features":["images"]},
                {"id":"mismatch","object":"model","supported_endpoint_types":["responses"],"wire_api":"messages",
                 "formats":{"input":["text"],"output":["text"]},"relay_http_features":["function_tools"]}
            ]}),
            1,
        );
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|row| row.features.is_empty()));
    }
}
