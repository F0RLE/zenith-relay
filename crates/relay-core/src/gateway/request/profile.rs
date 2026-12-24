use crate::model_metadata::rules::RouteProfile;
use crate::{AdapterError, WireApi};
use serde_json::Value;
use std::borrow::Cow;

pub(in crate::gateway) fn filtered_count(original: &Value, adjusted: &Value) -> u16 {
    if std::ptr::eq(original, adjusted) {
        return 0;
    }
    let count = |value: &Value| value["tools"].as_array().map_or(0, Vec::len);
    count(original)
        .saturating_sub(count(adjusted))
        .min(u16::MAX as usize) as u16
}

impl crate::runtime::ExecutorRoute {
    pub(in crate::gateway) fn profile_request<'a>(
        &self,
        request: &'a Value,
    ) -> Result<Cow<'a, Value>, AdapterError> {
        let Some(profile) = self.profile.as_deref() else {
            return Ok(Cow::Borrowed(request));
        };
        let upstream = self
            .adapter
            .upstream_protocol(self.client_wire_api)
            .wire_api();
        profile.request(request, self.client_wire_api, upstream)
    }
}

fn web_tool(tool: &Value) -> bool {
    matches!(
        tool["type"].as_str(),
        Some(
            "web_search"
                | "web_search_2025_08_26"
                | "web_search_preview"
                | "web_search_20250305"
                | "web_search_20260209"
        )
    )
}

fn search_history(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("web_search_call" | "web_search_tool_result")
    ) || (item["type"] == "server_tool_use" && item["name"] == "web_search")
        || item["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(search_history))
}

fn plain_search(tool: &Value) -> bool {
    tool.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "type" => true,
            "name" => value == "web_search",
            "external_web_access" => value == true,
            _ => value.is_null(),
        })
    })
}

impl RouteProfile {
    fn request<'a>(
        &self,
        request: &'a Value,
        wire: WireApi,
        upstream: WireApi,
    ) -> Result<Cow<'a, Value>, AdapterError> {
        let mut body = Cow::Borrowed(request);
        if let Some(levels) = &self.levels
            && let Some(effort) =
                crate::protocol::request_controls::explicit_reasoning_effort(request, wire)
        {
            let level = crate::catalog::canonical_reasoning_level(effort);
            if !levels.contains(&level) && !(level == "none" && levels.is_empty()) {
                return Err(AdapterError::reasoning_unsupported());
            }
        }
        if self.parallel == Some(false) && request["parallel_tool_calls"] == true {
            body.to_mut()["parallel_tool_calls"] = false.into();
        }
        let tools = request["tools"].as_array().map_or(&[][..], Vec::as_slice);
        if self.tool_search == Some(false)
            && tools
                .iter()
                .any(|tool| tool["type"] == "tool_search" || tool["defer_loading"] == true)
        {
            return Err(AdapterError::parameter_unsupported_for("tools.tool_search"));
        }
        // The selected DeepSeek Messages contract accepts custom tools, not
        // Anthropic's hosted web search. Never infer this from a display name.
        let custom_tools_only = upstream == WireApi::Messages
            && self
                .reference
                .as_deref()
                .is_some_and(|id| id.starts_with("deepseek/"));
        if self.web_search != Some(false) && !custom_tools_only {
            return Ok(body);
        }
        let denied = || AdapterError::parameter_unsupported_for("tools.web_search");
        let choice = &request["tool_choice"];
        if web_tool(choice)
            || choice == "web_search"
            || ["input", "messages"].iter().any(|key| {
                request[*key]
                    .as_array()
                    .is_some_and(|items| items.iter().any(search_history))
            })
            || !request["web_search_options"].is_null()
        {
            return Err(denied());
        }
        if !tools.iter().any(web_tool) {
            return Ok(body);
        }
        // Only omit optional declarations; never silently drop provider
        // filters, location, a forced tool choice or search results.
        let kind = choice.as_str().or_else(|| choice["type"].as_str());
        let optional = choice.is_null()
            || matches!(kind, Some("auto" | "none"))
            || (tools.iter().any(|t| !web_tool(t))
                && (matches!(kind, Some("required" | "any" | "function" | "custom"))
                    || (kind == Some("tool") && choice["name"] != "web_search")));
        if !optional
            || tools
                .iter()
                .any(|tool| web_tool(tool) && !plain_search(tool))
        {
            return Err(denied());
        }
        let fields = body.to_mut().as_object_mut().ok_or_else(denied)?;
        let tools = fields
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .ok_or_else(denied)?;
        tools.retain(|tool| !web_tool(tool));
        if tools.is_empty() {
            fields.remove("tools");
            fields.remove("tool_choice");
            fields.remove("parallel_tool_calls");
        }
        if let Some(include) = fields.get_mut("include").and_then(Value::as_array_mut) {
            include.retain(|entry| entry != "web_search_call.action.sources");
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_manual_budget_is_only_a_default_on_translated_requests() {
        use crate::model_metadata::ModelMetadataCatalog;
        use crate::{AdapterRequestContext, CacheWriteTtl, MessagesReasoningMode, SourceAdapter};

        let catalog = ModelMetadataCatalog::from_models_dev_json(&json!({
            "lab/budget":{"reasoning_options":[{"type":"budget_tokens","min":1377,"max":23571,"default":6333}]},
            "lab/both":{"reasoning_options":[{"type":"effort","values":["high"]},{"type":"budget_tokens"}]},
            "lab/optional":{"reasoning_options":[{"type":"budget_tokens","min":0,"max":23913}]}
        }).to_string()).unwrap();
        let prepare = |reference: &str, wire, request: Value, n| {
            let rule = RouteProfile {
                reference: Some(reference.into()),
                budget_tokens: n,
                ..Default::default()
            };
            let caps = rule.for_wire(
                Some(&catalog),
                catalog.capabilities_for("alias"),
                false,
                wire,
                false,
            );
            SourceAdapter::between(WireApi::Responses, wire)
                .unwrap()
                .prepare_request_with_capabilities(
                    AdapterRequestContext {
                        client_wire_api: WireApi::Responses,
                        request: &request,
                        model: "alias",
                        stream: true,
                        reasoning_mode: MessagesReasoningMode::Adaptive,
                        cache_write_ttl: CacheWriteTtl::Provider,
                        previous: None,
                        response_scope: "profile-test",
                        response_id_seed: "profile-test",
                    },
                    &caps,
                )
                .map(|p| p.upstream_body().clone())
        };
        let request = json!({"model":"alias","input":"Hello"});
        let messages = WireApi::Messages;
        let sent = prepare("lab/budget", messages, request.clone(), Some(7139)).unwrap();
        assert_eq!(sent["model"], "alias");
        assert_eq!(sent["thinking"]["budget_tokens"], 7139);
        let sent = prepare("lab/budget", WireApi::Gemini, request.clone(), Some(7139)).unwrap();
        assert_eq!(
            sent["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            7139
        );
        let sent = prepare("lab/optional", WireApi::Gemini, request.clone(), Some(0)).unwrap();
        assert_eq!(
            sent["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );
        for n in [None, Some(23572), Some(1376)] {
            assert!(
                prepare("lab/budget", messages, request.clone(), n)
                    .unwrap()
                    .get("thinking")
                    .is_none()
            );
        }
        let mut explicit = request.clone();
        explicit["reasoning"] = json!({"effort":"high"});
        let sent = prepare("lab/both", messages, explicit, Some(7139)).unwrap();
        assert_eq!(sent["output_config"]["effort"], "high");
        assert!(sent["thinking"].get("budget_tokens").is_none());
        let mut short = request;
        short["max_output_tokens"] = 7139.into();
        assert!(prepare("lab/budget", messages, short, Some(7139)).is_err());
    }

    #[test]
    fn profile_flash_reference_reaches_messages_without_changing_route_model() {
        use crate::model_metadata::ModelMetadataCatalog;
        use crate::{AdapterRequestContext, CacheWriteTtl, MessagesReasoningMode, SourceAdapter};

        let model = "deepseek-v4.1-flash-1214-uncensored";
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({"deepseek/deepseek-flash":{
                "reasoning":true, "tool_call":true,
                "reasoning_options":[{"type":"toggle"},{"type":"effort","values":["low","high","max"]}],
                "limit":{"context":1048576,"output":393216}
            }})
            .to_string(),
        )
        .unwrap();
        let rule = RouteProfile {
            reference: Some("deepseek/deepseek-flash".into()),
            ..Default::default()
        };
        let caps = rule.for_wire(
            Some(&catalog),
            catalog.capabilities_for(model),
            false,
            WireApi::Messages,
            false,
        );
        let adapter = SourceAdapter::between(WireApi::Responses, WireApi::Messages).unwrap();
        let mode = MessagesReasoningMode::Adaptive;
        assert!(adapter.supports_reasoning_effort_for_model(mode, "high", &caps));
        assert!(!adapter.supports_reasoning_effort_for_model(mode, "medium", &caps));
        let request = json!({
            "model": model, "input":"Hello", "reasoning":{"effort":"high"},
            "tools":[{"type":"function","name":"local_tool","parameters":{"type":"object","properties":{}}},
                     {"type":"web_search"}],
            "tool_choice":"auto"
        });
        let body = rule
            .request(&request, WireApi::Responses, WireApi::Messages)
            .unwrap();
        let native = rule
            .request(&request, WireApi::Responses, WireApi::Responses)
            .unwrap();
        assert_eq!(native["tools"], request["tools"]);
        let other = RouteProfile {
            reference: Some("other/deepseek-flash".into()),
            ..Default::default()
        };
        let untouched = other
            .request(&request, WireApi::Responses, WireApi::Messages)
            .unwrap();
        assert_eq!(untouched["tools"], request["tools"]);
        let prepared = adapter
            .prepare_request_with_capabilities(
                AdapterRequestContext {
                    client_wire_api: WireApi::Responses,
                    request: &body,
                    model,
                    stream: true,
                    reasoning_mode: mode,
                    cache_write_ttl: CacheWriteTtl::Provider,
                    previous: None,
                    response_scope: "profile-test",
                    response_id_seed: "profile-test",
                },
                &caps,
            )
            .unwrap();
        let upstream = prepared.upstream_body();
        assert_eq!(upstream["model"], model);
        assert_eq!(upstream["output_config"]["effort"], "high");
        assert_eq!(upstream["tools"].as_array().unwrap().len(), 1);
        assert_eq!(upstream["tools"][0]["name"], "local_tool");
    }

    #[test]
    fn profile_omits_only_optional_web_search_on_this_attempt() {
        let rule = RouteProfile {
            web_search: Some(false),
            ..Default::default()
        };
        let mut tools = (0..432)
            .map(|n| json!({"type":"function", "name":format!("f{n}")}))
            .collect::<Vec<_>>();
        tools.push(json!({"type":"web_search"}));
        let request = json!({"tools":tools,"tool_choice":"auto"});
        let adjusted = rule
            .request(&request, WireApi::Responses, WireApi::Messages)
            .unwrap();
        assert_eq!(filtered_count(&request, &adjusted), 1);
        assert_eq!(adjusted["tools"].as_array().unwrap(), &tools[..432]);
        assert_eq!(request["tools"][432]["type"], "web_search");
        for body in [
            json!({"tools":[{"type":"web_search"}],"tool_choice":"required"}),
            json!({"tools":[{"type":"web_search","filters":{"allowed_domains":["example.org"]}}]}),
            json!({"tool_choice":{"type":"web_search"}}),
            json!({"input":[{"type":"web_search_call"}]}),
            json!({"messages":[{"content":[{"type":"web_search_tool_result"}]}]}),
        ] {
            assert!(
                rule.request(&body, WireApi::Responses, WireApi::Messages)
                    .is_err()
            );
        }
    }
}
