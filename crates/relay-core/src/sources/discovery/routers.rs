//! Provider-specific `/models` evidence. A compatible path on another host
//! is not evidence of the price unit or of a router's feature semantics.
use crate::{
    CapabilityOrigin, CapabilityStatus, Error, ModelEndpointCapability, ModelTokenLimits,
    ProtocolFeature, Result, WireApi,
    catalog::canonicalize_known_reasoning_levels,
    pricing::decimal_to_scaled_allow_zero,
    providers::{claude, device, openrouter},
};
use serde_json::Value;
use url::Url;

mod kimi;
mod native;
mod openrouter_price;
mod xai;

pub(super) fn for_binding(
    base: &Url,
    wire: WireApi,
    payload: &mut Value,
    now: u64,
) -> Result<Vec<ModelEndpointCapability>> {
    use crate::providers::keys::{KIMI_AI, KIMI_COM};
    match base.as_str().trim_end_matches('/') {
        KIMI_AI | KIMI_COM => kimi::project(payload, wire, now),
        _ => project(base, payload, now),
    }
}

fn project(base: &Url, payload: &mut Value, now: u64) -> Result<Vec<ModelEndpointCapability>> {
    let hf = match base.as_str().trim_end_matches('/') {
        device::API_ROOT => true,
        openrouter::API_ROOT => false,
        claude::API_ROOT => return native::anthropic(payload, now),
        "https://generativelanguage.googleapis.com/v1beta"
        | "https://generativelanguage.googleapis.com/v1" => {
            return Ok(native::gemini(payload, now));
        }
        "https://api.x.ai/v1" | "https://us.api.x.ai/v1" => return xai::project(payload, now),
        _ => return Ok(Vec::new()),
    };
    let invalid = || Error::InvalidUpstreamResponse("invalid provider model list");
    let models = payload
        .get_mut("data")
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)?;
    let mut observations = Vec::new();
    for model in models.iter_mut() {
        let id = model
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?
            .trim();
        if id.is_empty() {
            return Err(invalid());
        }
        let mut observation =
            ModelEndpointCapability::catalog_observation(id, WireApi::ChatCompletions, now);
        let mut enable = |feature| {
            observation
                .features
                .insert(feature, CapabilityStatus::Declared);
        };
        if contains(&model["architecture"]["input_modalities"], "image") {
            enable(ProtocolFeature::Images);
        }
        if hf {
            let providers = model["providers"].as_array().ok_or_else(invalid)?;
            if !providers
                .iter()
                .all(|p| matches!(p["status"].as_str(), Some("live" | "error")))
            {
                return Err(invalid());
            }
            let live: Vec<_> = providers.iter().filter(|p| p["status"] == "live").collect();
            if live.is_empty() {
                continue;
            }
            // An unpinned router can pick any live backend. Never combine a
            // cheap provider's input with another provider's output or tools.
            for (name, feature) in [
                ("supports_tools", ProtocolFeature::FunctionTools),
                (
                    "supports_structured_output",
                    ProtocolFeature::StructuredOutput,
                ),
            ] {
                if live.iter().all(|p| p[name] == true) {
                    enable(feature);
                }
            }
            if live
                .iter()
                .all(|p| contains(&p["supported_parameters"], "tool_choice"))
            {
                enable(ProtocolFeature::ToolChoice);
            }
            let reasoning = &model["reasoning"];
            if reasoning.is_object() {
                enable(ProtocolFeature::Reasoning);
                observation.reasoning_efforts = canonicalize_known_reasoning_levels(
                    reasoning["supported_efforts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|s| *s != "none" || reasoning["mandatory"] != true),
                );
            }
            observation.token_limits = limits(&live);
            if let Some(pricing) = common_price(&live) {
                model["pricing"] = pricing;
            } else if let Some(fields) = model.as_object_mut() {
                fields.remove("pricing");
            }
        } else {
            // OpenRouter parameters describe the Chat surface, not every
            // sibling protocol. A missing field is not an explicit denial.
            let supported = &model["supported_parameters"];
            for (param, feature) in [
                ("tools", ProtocolFeature::FunctionTools),
                ("tool_choice", ProtocolFeature::ToolChoice),
                ("structured_outputs", ProtocolFeature::StructuredOutput),
                ("reasoning", ProtocolFeature::Reasoning),
                ("reasoning_effort", ProtocolFeature::Reasoning),
            ] {
                if contains(supported, param) {
                    enable(feature);
                }
            }
            observation.token_limits =
                limits(&[&model["top_provider"]]).constrained_by(ModelTokenLimits {
                    context: model["context_length"].as_u64(),
                    ..Default::default()
                });
            if let Some(quote) = openrouter_price::price(&model["pricing"]) {
                model["pricing"] = serde_json::to_value(quote).map_err(|_| invalid())?;
            } else if let Some(fields) = model.as_object_mut() {
                fields.remove("pricing");
            }
        }
        if !observation.features.is_empty() || !observation.token_limits.is_empty() {
            observations.push(observation);
        }
    }
    if hf {
        models.retain(|m| {
            m["providers"]
                .as_array()
                .is_some_and(|providers| providers.iter().any(|p| p["status"] == "live"))
        });
    }
    Ok(observations)
}

// A nonzero rate below our precision is unknown, not evidence of free tokens.
fn catalog_rate(value: &Value, scale: u128) -> Option<u64> {
    let number;
    let text = match value {
        Value::Number(n) => {
            number = n.to_string();
            number.as_str()
        }
        Value::String(s) => s.trim(),
        _ => return None,
    };
    let amount = decimal_to_scaled_allow_zero(text, scale).ok()?;
    let mantissa = text.split(['e', 'E']).next()?;
    (amount != 0 || mantissa.bytes().all(|b| matches!(b, b'0' | b'.'))).then_some(amount)
}

fn contains(list: &Value, value: &str) -> bool {
    list.as_array()
        .is_some_and(|a| a.iter().any(|v| v == value))
}

fn limits(rows: &[&Value]) -> ModelTokenLimits {
    let ceiling = |field: &str| {
        rows.iter().try_fold(u64::MAX, |max, row| {
            row[field].as_u64().filter(|n| *n > 0).map(|n| n.min(max))
        })
    };
    ModelTokenLimits {
        context: ceiling("context_length"),
        output: ceiling("max_completion_tokens"),
        input: None,
    }
    .validated()
}

// Hugging Face reports USD per million, not OpenRouter's USD per token.
fn common_price(rows: &[&Value]) -> Option<Value> {
    let mut result = serde_json::json!({});
    for (key, field, required) in [
        ("input", "inputMicroUsdPerMillion", true),
        ("output", "outputMicroUsdPerMillion", true),
        ("input_cache_read", "cachedInputMicroUsdPerMillion", false),
        ("input_cache_write", "cacheWriteMicroUsdPerMillion", false),
    ] {
        let read = |provider: &Value| catalog_rate(provider["pricing"].get(key)?, 1_000_000);
        let rate = read(rows.first()?);
        if let Some(value) = rate
            && rows.iter().all(|p| read(p) == rate)
        {
            result[field] = value.into();
        } else if required {
            return None;
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::discovery::detected_model_price;
    use serde_json::json;

    #[test]
    fn no_partial_hf_page_can_replace_a_previous_inventory() {
        let url = Url::parse(device::API_ROOT).unwrap();
        for value in [Value::Null, json!({}), json!([{"status":"other"}])] {
            let mut page = json!({"data":[
                {"id":"org/a","providers":[{"status":"live"}]},
                {"id":"org/b","providers":value}
            ]});
            assert!(project(&url, &mut page, 1).is_err());
        }
        assert!(project(&url, &mut json!({"data":[{"id":"org/a"}]}), 1).is_err());
    }

    #[test]
    fn live_providers_must_agree_on_quotes_and_features() {
        let url = Url::parse(device::API_ROOT).unwrap();
        let row = json!({
            "status":"live", "pricing":{"input":0.3,"output":1.2,"input_cache_read":0.006},
            "supports_tools":true, "context_length":64000, "max_completion_tokens":8192
        });
        let mut payload = json!({"data":[{
            "id":"org/first","providers":[row,row,{"status":"error"}],
            "reasoning":{"mandatory":true,"supported_efforts":["high","other","none","low"]}
        },{"id":"org/down","providers":[{"status":"error"}]}]});
        payload["data"][0]["providers"][1]["context_length"] = 32000.into();
        let observations = project(&url, &mut payload, 1).unwrap();
        assert_eq!(payload["data"].as_array().unwrap().len(), 1);
        let price = detected_model_price(&payload["data"][0]).unwrap();
        assert_eq!(price.input_micro_usd_per_million, 300_000);
        assert_eq!(price.output_micro_usd_per_million, 1_200_000);
        assert_eq!(price.cached_input_micro_usd_per_million, Some(6_000));
        let o = &observations[0];
        assert_eq!(o.token_limits.context, Some(32000));
        assert_eq!(o.token_limits.output, Some(8192));
        assert_eq!(o.status, CapabilityStatus::Unknown);
        assert_eq!(o.reasoning_efforts, ["low", "high"]);
        assert!(o.features.contains_key(&ProtocolFeature::FunctionTools));
        let second = &mut payload["data"][0]["providers"][1];
        second["pricing"]["input"] = 2.into();
        second["supports_tools"] = false.into();
        second["context_length"] = Value::Null;
        let obs = project(&url, &mut payload, 2).unwrap();
        assert!(detected_model_price(&payload["data"][0]).is_none());
        assert!(
            !obs[0]
                .features
                .contains_key(&ProtocolFeature::FunctionTools)
        );
        assert_eq!(obs[0].token_limits.context, None);
    }

    #[test]
    fn conditional_prices_and_similar_domains_do_not_grant_a_flat_quote_or_route() {
        let mut payload = json!({"data":[{
            "id":"org/example", "supported_parameters":["tools","structured_outputs"],
            "pricing":{"prompt":"0.000001","completion":"0.000002","overrides":[{"utc_start":30}]},
            "context_length":16000,"top_provider":{"context_length":32000,"max_completion_tokens":8192}
        }]});
        let fake = Url::parse("https://openrouter.ai.example.test/api/v1").unwrap();
        assert!(project(&fake, &mut payload, 0).unwrap().is_empty());
        assert!(detected_model_price(&payload["data"][0]).is_some());
        let real = Url::parse(openrouter::API_ROOT).unwrap();
        let obs = project(&real, &mut payload, 1).unwrap();
        assert_eq!(obs[0].upstream_wire_api, WireApi::ChatCompletions);
        assert_eq!(obs[0].token_limits.context, Some(16000));
        assert_eq!(obs[0].token_limits.output, Some(8192));
        assert!(detected_model_price(&payload["data"][0]).is_none());
        let mut config = crate::SourceProtocolConfig::default();
        let mut all = super::super::catalog_capabilities(&payload, 1);
        all.extend(obs);
        config.merge_catalog(all);
        let models = ["org/example".into()];
        let effective = config.effective_capabilities(openrouter::API_ROOT, &models);
        let chat = effective
            .iter()
            .find(|c| c.upstream_wire_api == WireApi::ChatCompletions)
            .unwrap();
        assert_eq!(chat.token_limits.output, Some(8192));
        assert_eq!(chat.token_limits.context, Some(16000));
        assert_eq!(
            chat.features.get(&ProtocolFeature::FunctionTools),
            Some(&CapabilityStatus::Declared)
        );
        assert!(
            effective
                .iter()
                .filter(|c| c.upstream_wire_api != WireApi::ChatCompletions)
                .all(|c| !c.features.contains_key(&ProtocolFeature::FunctionTools))
        );
        let routes = config
            .resolve(openrouter::API_ROOT, &models, &[], WireApi::Responses)
            .unwrap();
        assert!(
            routes
                .iter()
                .any(|b| b.upstream_protocol().wire_api() == WireApi::ChatCompletions)
        );
    }
}
