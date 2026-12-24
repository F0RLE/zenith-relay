use super::*;

fn feature(item: &mut ModelEndpointCapability, feature: ProtocolFeature, supported: &Value) {
    if let Some(supported) = supported.as_bool() {
        let status = if supported {
            CapabilityStatus::Declared
        } else {
            CapabilityStatus::Unsupported
        };
        item.features.insert(feature, status);
    }
}

pub(super) fn anthropic(payload: &Value, now: u64) -> Result<Vec<ModelEndpointCapability>> {
    let invalid = || Error::InvalidUpstreamResponse("invalid Anthropic model list");
    let rows = payload
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    let mut observations = Vec::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(invalid)?;
        if row["type"] != "model" {
            continue;
        }
        let mut item = ModelEndpointCapability::catalog_observation(id, WireApi::Messages, now);
        if row["lifecycle"] == "retired" {
            // Keep the historical model in inventory but do not choose it for
            // Messages. A scheduled retirement or deprecation is not retirement.
            item.status = CapabilityStatus::Unsupported;
        }
        let caps = &row["capabilities"];
        for (key, kind) in [
            ("thinking", ProtocolFeature::Reasoning),
            ("image_input", ProtocolFeature::Images),
            ("structured_outputs", ProtocolFeature::StructuredOutput),
        ] {
            feature(&mut item, kind, &caps[key]["supported"]);
        }
        let efforts = &caps["effort"];
        if efforts["supported"] == true && caps["thinking"]["supported"] != false {
            item.reasoning_efforts = canonicalize_known_reasoning_levels(
                ["low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .filter(|level| efforts[*level]["supported"] == true),
            );
        }
        // Only Anthropic ModelInfo defines max_tokens as an output ceiling.
        // In generic catalogs it can be a generation default.
        item.token_limits = ModelTokenLimits::from_catalog(row).constrained_by(ModelTokenLimits {
            output: row["max_tokens"].as_u64(),
            ..Default::default()
        });
        if !item.features.is_empty()
            || !item.reasoning_efforts.is_empty()
            || !item.token_limits.is_empty()
            || item.status != CapabilityStatus::Unknown
        {
            observations.push(item);
        }
    }
    Ok(observations)
}

pub(super) fn gemini(payload: &Value, now: u64) -> Vec<ModelEndpointCapability> {
    let mut observations = Vec::new();
    for row in payload["models"].as_array().into_iter().flatten() {
        let Some(id) = row["name"].as_str().and_then(|s| s.strip_prefix("models/")) else {
            continue;
        };
        if row["thinking"].is_boolean()
            && contains(&row["supportedGenerationMethods"], "generateContent")
        {
            let mut item = ModelEndpointCapability::catalog_observation(id, WireApi::Gemini, now);
            feature(&mut item, ProtocolFeature::Reasoning, &row["thinking"]);
            // No effort menu, Interactions support or combined window is implicit.
            observations.push(item);
        }
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn anthropic_catalog_flags_are_messages_only_and_do_not_grant_a_route() {
        let mut page = json!({"data":[
            {"id":"active","type":"model","max_tokens":8192,"max_input_tokens":200000,
             "lifecycle":"deprecated","capabilities":{
                "thinking":{"supported":true}, "server_tools":{"supported":true},
                "image_input":{"supported":true}, "structured_outputs":{"supported":false},
                "effort":{"supported":true,"low":{"supported":true},"max":{"supported":true},
                    "xhigh":{"supported":false},"secret":{"supported":true}}
             }},
            {"id":"old","type":"model","lifecycle":"retired"},
            {"id":"unknown","type":"model","max_tokens":0,"capabilities":null}
        ]});
        let run = |root: &str, page: &mut Value| {
            super::super::project(&Url::parse(root).unwrap(), page, 42).unwrap()
        };
        assert!(run("https://api.anthropic.com.invalid/v1", &mut page).is_empty());
        let rows = run("https://api.anthropic.com/v1/", &mut page);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].upstream_wire_api, WireApi::Messages);
        assert_eq!(rows[0].status, CapabilityStatus::Unknown);
        assert_eq!(rows[0].token_limits.output, Some(8192));
        assert_eq!(rows[0].token_limits.input, Some(200_000));
        assert_eq!(rows[0].reasoning_efforts, ["low", "max"]);
        assert_eq!(
            rows[0].features[&ProtocolFeature::Images],
            CapabilityStatus::Declared
        );
        assert_eq!(
            rows[0].features[&ProtocolFeature::StructuredOutput],
            CapabilityStatus::Unsupported
        );
        assert!(
            !rows[0]
                .features
                .contains_key(&ProtocolFeature::FunctionTools)
        );
        assert_eq!(rows[1].status, CapabilityStatus::Unsupported);
    }

    #[test]
    fn gemini_thinking_is_not_an_effort_list_or_an_interactions_declaration() {
        let mut page = json!({"models":[
            {"name":"models/chat","supportedGenerationMethods":["generateContent"],"thinking":true},
            {"name":"models/simple","supportedGenerationMethods":["generateContent"],"thinking":false},
            {"name":"models/other","supportedGenerationMethods":["countTokens"],"thinking":true},
            {"name":"models/unknown","supportedGenerationMethods":["generateContent"]}
        ]});
        let url = Url::parse("https://generativelanguage.googleapis.com/v1beta/").unwrap();
        let rows = super::super::project(&url, &mut page, 41).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.upstream_wire_api == WireApi::Gemini
                    && row.reasoning_efforts.is_empty()
                    && row.status == CapabilityStatus::Unknown)
        );
        assert_eq!(
            rows[0].features[&ProtocolFeature::Reasoning],
            CapabilityStatus::Declared
        );
        assert_eq!(
            rows[1].features[&ProtocolFeature::Reasoning],
            CapabilityStatus::Unsupported
        );
    }
}
