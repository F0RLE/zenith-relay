use super::*;

// Kimi Code has one catalog URL. A preferred protocol is not a list of
// supported endpoints, and a read on one binding cannot qualify another.
pub(super) fn project(
    payload: &Value,
    wire: WireApi,
    now: u64,
) -> Result<Vec<ModelEndpointCapability>> {
    use CapabilityStatus::{Declared, Unsupported};
    use ProtocolFeature::{FunctionTools, Images, Reasoning};
    let protocol = match wire {
        WireApi::ChatCompletions => "kimi",
        WireApi::Responses => "response",
        WireApi::Messages => "anthropic",
        _ => return Ok(Vec::new()),
    };
    let mut observations = Vec::new();
    for row in payload["data"].as_array().into_iter().flatten() {
        // Bare IDs and legacy catalogs still go through generic discovery.
        let Some(limit) = row.get("limit") else {
            continue;
        };
        let invalid = || Error::InvalidUpstreamResponse("invalid Kimi Code model limit");
        let context = match &limit["context"] {
            Value::String(s) if s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
            value => value.as_u64(),
        }
        .filter(|&n| n > 0)
        .ok_or_else(invalid)?;
        let id = row["id"].as_str().ok_or_else(invalid)?.trim();
        let mut item = ModelEndpointCapability::catalog_observation(id, wire, now);
        item.token_limits = ModelTokenLimits::from_catalog(row).constrained_by(ModelTokenLimits {
            context: Some(context),
            ..Default::default()
        });
        if row.get("protocol").is_none_or(|p| p == protocol) {
            if let Some(tools) = row["supports_tool_use"].as_bool() {
                item.features
                    .insert(FunctionTools, if tools { Declared } else { Unsupported });
            }
            if contains(&row["modalities"]["input"], "image") {
                item.features.insert(Images, Declared);
            }
            let reasoning = &row["reasoning"];
            match reasoning["type"].as_str() {
                Some(mode @ ("only" | "both")) => {
                    item.features.insert(Reasoning, Declared);
                    item.reasoning_efforts = canonicalize_known_reasoning_levels(
                        reasoning["effort"]["valid"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    );
                    if mode == "only" {
                        item.reasoning_efforts.retain(|level| level != "none");
                    }
                }
                Some("none") => {
                    item.features.insert(Reasoning, Unsupported);
                }
                _ => {}
            }
        }
        observations.push(item);
    }
    Ok(observations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn managed_model_facts_do_not_cross_destinations_or_grant_a_protocol() {
        let mut payload = json!({"data":[{
            "id":"fixture","limit":{"context":8192},"protocol":"anthropic",
            "reasoning":{"type":"both","effort":{"valid":["high","none"]}},
            "modalities":{"input":["text","image"]},"tools":{"dynamic_load":true}
        }]});
        let read = |root, wire, body: &mut Value| {
            super::super::for_binding(&Url::parse(root).unwrap(), wire, body, 9)
        };
        for root in [
            "https://api.kimi.ai.invalid/coding/v1",
            "https://api.kimi.com/v1",
            "https://api.moonshot.ai/v1",
            "https://api.kimi.ai:444/coding/v1",
        ] {
            let rows = read(root, WireApi::Messages, &mut payload).unwrap();
            assert!(rows.is_empty());
        }
        let root = crate::providers::keys::KIMI_COM;
        let chat = &read(root, WireApi::ChatCompletions, &mut payload).unwrap()[0];
        assert_eq!(chat.status, CapabilityStatus::Unknown);
        assert!(chat.features.is_empty() && chat.reasoning_efforts.is_empty());
        let msg = &read(root, WireApi::Messages, &mut payload).unwrap()[0];
        assert_eq!(msg.reasoning_efforts, ["none", "high"]);
        assert!(!msg.features.contains_key(&ProtocolFeature::FunctionTools));
        for bad in [json!(0), json!("big"), json!(-1), json!(1.5), Value::Null] {
            payload["data"][0]["limit"]["context"] = bad;
            assert!(read(root, WireApi::Messages, &mut payload).is_err());
        }
    }
}
