use crate::outbound::TextRoute;
use axum::http::{Request, Uri};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;
use zenith_relay_core::gateway::hosted::{
    HostedAttempt, HostedBodyBinding, HostedTerminalKind, HostedTextRequest, HostedUsage,
    hosted_has_text, hosted_probe_body, hosted_text_path,
};
use zenith_relay_core::{ProtocolFeature, WireApi};

pub(super) const CHECK_INPUT: &str = "Reply with OK.";
// A synthetic 64x64 square. Do not put its answer in the prompt.
const BLUE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABAAQMAAACQp+OdAAAAA1BMVEUAAP+KeNJXAAAAEElEQVR4nGNgGAWjgIFsAAACQAABNnHgXQAAAABJRU5ErkJggg==";

pub(super) enum Mode<'a> {
    Health(Option<&'a super::Conversion>),
    Stream(&'a crate::inference::SourceBinding),
    Json(&'a super::Profile),
}

// A fresh qualification has no committed native turn. Ask for a real
// function call, never forge its history or execute a model-supplied tool.
fn function_probe(wire: WireApi, features: &BTreeSet<ProtocolFeature>, body: &mut Value) {
    if !features.contains(&ProtocolFeature::FunctionTools) {
        return;
    }
    let prompt = "Call echo once with the value OK.";
    let function = json!({"name":"echo","parameters":{
        "type":"object","properties":{"value":{"type":"string"}},"required":["value"]
    }});
    let forced = features.contains(&ProtocolFeature::ToolChoice);
    if wire == WireApi::GeminiInteractions {
        body["input"] = json!(prompt);
        let mut tool = function;
        tool["type"] = json!("function");
        body["tools"] = json!([tool]);
        if forced {
            body["generation_config"]["tool_choice"] =
                json!({"allowed_tools":{"mode":"any","tools":["echo"]}});
        }
    } else if wire == WireApi::Gemini {
        body["contents"] = json!([{"role":"user","parts":[{"text":prompt}]}]);
        body["tools"] = json!([{"functionDeclarations":[
            {"name":"echo","parametersJsonSchema":function["parameters"]}
        ]}]);
        if forced {
            body["toolConfig"] = json!({"functionCallingConfig":{
                "mode":"ANY","allowedFunctionNames":["echo"]
            }});
        }
    } else if wire == WireApi::Messages {
        body["messages"] = json!([{"role":"user","content":prompt}]);
        body["tools"] = json!([{"name":"echo","input_schema":function["parameters"]}]);
        if forced {
            body["tool_choice"] = json!({"type":"tool","name":"echo"});
        }
    } else if wire == WireApi::ChatCompletions {
        body["messages"] = json!([{"role":"user","content":prompt}]);
        body["tools"] = json!([{"type":"function","function":function}]);
        if forced {
            body["tool_choice"] = json!({"type":"function","function":{"name":"echo"}});
        }
    } else {
        let mut tool = function;
        tool["type"] = json!("function");
        body["tools"] = json!([tool]);
        body["input"] = json!(prompt);
        if forced {
            body["tool_choice"] = json!({"type":"function","name":"echo"});
        }
    }
}

fn echo_call(id: &Value, function: &Value) -> bool {
    function["name"] == "echo"
        && id
            .as_str()
            .is_some_and(|id| zenith_relay_core::is_ascii_token(id, 256))
        && function["arguments"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            == Some(json!({"value":"OK"}))
}

fn confirmed_response_call(reply: &Value) -> bool {
    let Some(output) = reply["output"].as_array() else {
        return false;
    };
    let mut calls = output.iter().filter(|item| item["type"] == "function_call");
    reply["status"] == "completed"
        && calls
            .next()
            .is_some_and(|call| echo_call(&call["call_id"], call))
        && calls.next().is_none()
}

fn confirmed_chat_call(reply: &Value) -> bool {
    let choice = &reply["choices"][0];
    let message = &choice["message"];
    reply["object"] == "chat.completion"
        && reply["choices"].as_array().is_some_and(|a| a.len() == 1)
        && choice["finish_reason"] == "tool_calls"
        && message["role"] == "assistant"
        && message["tool_calls"].as_array().is_some_and(|a| {
            a.len() == 1 && a[0]["type"] == "function" && echo_call(&a[0]["id"], &a[0]["function"])
        })
}

// Replace the operator's single probe, never start a second generation.
// No tool is executed. Its synthetic result and the expected call are local.
fn message_probe(
    endpoint: &str,
    features: &BTreeSet<ProtocolFeature>,
    body: &mut Value,
) -> Result<(), &'static str> {
    use ProtocolFeature::{
        FunctionTools, Images, ParallelToolCalls, Reasoning, StructuredOutput, ToolChoice,
    };
    let parallel = features.contains(&ParallelToolCalls);
    if !crate::inference::direct_claude(endpoint)
        || features.iter().any(|f| {
            !matches!(
                f,
                FunctionTools
                    | ToolChoice
                    | ParallelToolCalls
                    | Reasoning
                    | Images
                    | StructuredOutput
            )
        })
        || (parallel && !features.contains(&ToolChoice))
        || (features.contains(&ToolChoice) && !features.contains(&FunctionTools))
    {
        return Err("invalid native Messages feature profile");
    }
    if features.contains(&FunctionTools) {
        let start = if features.contains(&Images) || features.contains(&StructuredOutput) {
            "Call echo with start, then follow the next instruction."
        } else if parallel {
            "Call echo with start. Then in one turn call echo twice in parallel: once with the result and once with SECOND."
        } else {
            "Call echo with start, then call echo with its result."
        };
        body["tools"] = json!([{"name":"echo","input_schema":{"type":"object",
            "properties":{"value":{"type":"string"}},"required":["value"]}}]);
        body["messages"] = json!([
            {"role":"user","content":start},
            {"role":"assistant","content":[{"type":"tool_use","id":"toolu_probe",
                "name":"echo","input":{"value":"start"}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_probe","content":"OK"}]}
        ]);
        if features.contains(&ToolChoice) {
            body["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":!parallel});
        }
    }
    if features.contains(&Reasoning) {
        body["thinking"] = json!({"type":"adaptive"});
    }
    if features.contains(&StructuredOutput) {
        if features.contains(&FunctionTools) {
            body["tools"][0]["strict"] = json!(true);
            body["tools"][0]["input_schema"]["additionalProperties"] = json!(false);
        }
        body["output_config"] = json!({"format":{"type":"json_schema","schema":{
            "type":"object","properties":{"value":{"type":"string"}},
            "required":["value"],"additionalProperties":false
        }}});
    }
    if features.contains(&Images) || features.contains(&StructuredOutput) {
        let tools = features.contains(&FunctionTools);
        let parts = if tools {
            &mut body["messages"][2]["content"]
        } else {
            body["messages"][0]["content"] = json!([]);
            &mut body["messages"][0]["content"]
        };
        let parts = parts.as_array_mut().ok_or("invalid probe content")?;
        let mut prompt = if features.contains(&Images) {
            parts.push(json!({"type":"image","source":{
                "type":"base64","media_type":"image/png","data":BLUE_PNG
            }}));
            String::from("Use the square's color in uppercase as the value.")
        } else {
            String::from("Use OK as the value.")
        };
        if features.contains(&StructuredOutput) {
            prompt.push_str(" Output a JSON object with just the field value.");
        } else if !tools {
            prompt.push_str(" Reply with the value only.");
        }
        if parallel {
            prompt.push_str(" In one turn call echo twice in parallel: once with that value and once with SECOND.");
        } else if tools {
            prompt.push_str(" Then call echo once with that value.");
        }
        parts.push(json!({"type":"text","text":prompt}));
    }
    Ok(())
}

pub(super) fn confirmed(
    wire: WireApi,
    features: &BTreeSet<ProtocolFeature>,
    reply: &Value,
) -> bool {
    use ProtocolFeature::{FunctionTools, Images, Reasoning, StructuredOutput};
    if features.is_empty() {
        return hosted_has_text(wire, reply);
    }
    if wire == WireApi::Responses {
        return features.contains(&FunctionTools) && confirmed_response_call(reply);
    }
    if wire == WireApi::ChatCompletions {
        return features.contains(&FunctionTools) && confirmed_chat_call(reply);
    }
    if wire == WireApi::GeminiInteractions {
        let Some(steps) = reply["steps"].as_array() else {
            return false;
        };
        let mut calls = steps.iter().filter(|v| v["type"] == "function_call");
        return features.contains(&FunctionTools)
            && reply["object"] == "interaction"
            && reply["status"] == "requires_action"
            && calls.next().is_some_and(|call| {
                call["name"] == "echo"
                    && call["arguments"] == json!({"value":"OK"})
                    && call["id"]
                        .as_str()
                        .is_some_and(|id| zenith_relay_core::is_ascii_token(id, 256))
            })
            && calls.next().is_none();
    }
    if wire == WireApi::Gemini {
        let candidate = &reply["candidates"][0];
        let parts = candidate["content"]["parts"].as_array();
        return features.contains(&FunctionTools)
            && candidate["finishReason"] == "STOP"
            && parts.is_some_and(|parts| {
                let mut calls = parts.iter().filter_map(|part| part.get("functionCall"));
                calls.next().is_some_and(|call| {
                    call["name"] == "echo"
                        && call["args"] == json!({"value":"OK"})
                        && call["id"]
                            .as_str()
                            .is_some_and(|id| zenith_relay_core::is_ascii_token(id, 256))
                }) && calls.next().is_none()
            });
    }
    let Some(parts) = reply["content"].as_array() else {
        return false;
    };
    let present = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    if features.contains(&Reasoning)
        && !parts.iter().any(|b| {
            (b["type"] == "thinking" && present(&b["signature"]) && b["thinking"].is_string())
                || (b["type"] == "redacted_thinking" && present(&b["data"]))
        })
    {
        return false;
    }
    let expected = if features.contains(&Images) {
        "BLUE"
    } else {
        "OK"
    };
    if features.contains(&StructuredOutput)
        || (features.contains(&Images) && !features.contains(&FunctionTools))
    {
        let mut text = parts.iter().filter(|v| v["type"] == "text");
        let Some(value) = text.next().and_then(|v| v["text"].as_str()) else {
            return false;
        };
        if text.next().is_some() {
            return false;
        }
        if features.contains(&StructuredOutput) {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Answer {
                value: String,
            }
            if !serde_json::from_str::<Answer>(value).is_ok_and(|v| v.value == expected) {
                return false;
            }
        } else if value.trim() != expected {
            return false;
        }
    }
    if !features.contains(&FunctionTools) {
        return hosted_has_text(wire, reply);
    }
    let mut wanted = BTreeSet::from([expected]);
    if features.contains(&ProtocolFeature::ParallelToolCalls) {
        wanted.insert("SECOND");
    }
    let mut ids = BTreeSet::new();
    reply["stop_reason"] == "tool_use"
        && parts.iter().filter(|b| b["type"] == "tool_use").all(|b| {
            b["name"] == "echo"
                && b["input"].as_object().is_some_and(|input| input.len() == 1)
                && b["input"]["value"]
                    .as_str()
                    .is_some_and(|s| wanted.remove(s))
                && b["id"].as_str().is_some_and(|id| {
                    id != "toolu_probe"
                        && zenith_relay_core::is_ascii_token(id, 256)
                        && ids.insert(id)
                })
        })
        && wanted.is_empty()
}

pub(super) struct TextProbe {
    pub(super) attempt: HostedAttempt,
    uri: Uri,
    body: Vec<u8>,
    pub(super) input_bytes: usize,
}

impl TextProbe {
    pub(super) fn new(
        route: &TextRoute<'_>,
        scope: Uuid,
        check: Uuid,
        model: &str,
        max_input_bytes: usize,
        max_output_tokens: i32,
        mode: Mode<'_>,
    ) -> Result<Self, &'static str> {
        let stream = matches!(mode, Mode::Stream(_));
        let (invalid_model, invalid_body) = if stream {
            ("invalid stream fixture model", "invalid stream probe body")
        } else {
            ("invalid qualification model", "invalid probe body")
        };
        let (conversion, interaction, messages) = match mode {
            Mode::Health(c) => (c, None, None),
            Mode::Stream(b) => (
                b.conversion.as_ref(),
                b.interaction.as_ref(),
                Some(&b.message_features),
            ),
            Mode::Json(p) => (
                p.conversion.as_ref(),
                p.interaction.as_ref(),
                Some(&p.message_features),
            ),
        };
        let messages = messages.filter(|f| !f.is_empty());
        if messages.is_some() && (interaction.is_some() || conversion.is_some()) {
            return Err("ambiguous qualification profile");
        }
        if conversion.is_some_and(|c| !c.valid(route.endpoint())) {
            return Err("invalid conversion profile");
        }
        if interaction.is_some_and(|i| conversion.is_some() || !i.valid(route.endpoint())) {
            return Err("invalid native Interactions profile");
        }
        let wire = conversion.map_or(route.wire_api(), |c| c.client_wire);
        let uri = hosted_text_path(wire, model, stream)
            .and_then(|path| path.parse().ok())
            .ok_or(invalid_model)?;
        // Gemini can spend part of the output budget on thinking.
        let wants = |feature| messages.is_some_and(|f| f.contains(&feature));
        let cap = max_output_tokens.min(match route.wire_api() {
            WireApi::Gemini | WireApi::GeminiInteractions | WireApi::ChatCompletions => 2048,
            WireApi::Messages if wants(ProtocolFeature::Reasoning) => 2048,
            WireApi::Messages if wants(ProtocolFeature::ParallelToolCalls) => 256,
            _ => 64,
        });
        let mut body = hosted_probe_body(wire, model, CHECK_INPUT, cap, stream);
        if let Some(i) = interaction {
            body["store"] = json!(i.store);
            function_probe(wire, &i.features, &mut body);
        } else if let Some(c) = conversion
            && !matches!(mode, Mode::Health(_))
        {
            function_probe(wire, &c.features, &mut body);
        } else if let Some(features) = messages {
            message_probe(route.endpoint(), features, &mut body)?;
        }
        let mut body = serde_json::to_vec(&body).map_err(|_| invalid_body)?;
        let (input_bytes, body_binding) = if interaction.is_some() {
            // Use the customer parser with a synthetic single-operation
            // namespace. A probe never publishes a continuation binding.
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("x-session-id", "qualification".parse().unwrap());
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, check.as_bytes());
            let text = HostedTextRequest::parse_http(&uri, &body, &key, &headers)
                .map_err(|_| invalid_body)?;
            body = text.body().to_vec();
            (text.input_bytes, text.body_binding())
        } else {
            let text = HostedTextRequest::parse(&uri, &body).ok_or(invalid_body)?;
            if messages.is_some_and(|f| text.http_features() != f) {
                return Err("native Messages probe does not exercise the approved features");
            }
            (text.input_bytes, HostedBodyBinding::from_bytes(&body))
        };
        if input_bytes > max_input_bytes {
            return Err("probe exceeds approved input bound");
        }
        let id = check.to_string();
        let attempt = HostedAttempt {
            workspace_id: scope.to_string(),
            key_id: id.clone(),
            request_id: id.clone(),
            attempt_id: id,
            source_id: route.source_id().to_string(),
            model_id: model.to_owned(),
            wire_api: wire,
            provider_revision: None,
            authority_revision: 1,
            tariff_revision: 1,
            bound_micro_usd: 0,
            body_binding,
            max_input_bytes,
            max_output_tokens: cap as u32,
            gemini_cache: None,
        };
        Ok(Self {
            attempt,
            uri,
            body,
            input_bytes,
        })
    }

    pub(super) fn request(&self) -> Request<&[u8]> {
        Request::post(self.uri.clone())
            .body(self.body.as_slice())
            .expect("validated qualification URI")
    }

    pub(super) fn completed_with_usage(
        &self,
        kind: HostedTerminalKind,
        usage: HostedUsage,
        tokens_per_byte: i32,
        overhead_tokens: i32,
    ) -> bool {
        if kind != HostedTerminalKind::Completed {
            return false;
        }
        let [Some(input), Some(_), Some(output)] = usage.billable() else {
            return false;
        };
        let input_cap =
            self.input_bytes as i64 * i64::from(tokens_per_byte) + i64::from(overhead_tokens);
        (1..=input_cap).contains(&input)
            && (1..=i64::from(self.attempt.max_output_tokens)).contains(&output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtocolFeature::{
        FunctionTools, Images, MessageThreads, ParallelToolCalls, Reasoning, StructuredOutput,
        ToolChoice,
    };

    #[test]
    fn native_parallel_profile_needs_two_distinct_results_on_the_same_turn() {
        let endpoint = "https://api.anthropic.com/v1/messages";
        let wire = WireApi::Messages;
        let wanted = [FunctionTools, ToolChoice, ParallelToolCalls, Reasoning].into();
        for stream in [false, true] {
            let mut body = hosted_probe_body(wire, "fixture", CHECK_INPUT, 2048, stream);
            let invalid = [FunctionTools, ParallelToolCalls].into();
            assert!(message_probe(endpoint, &invalid, &mut body).is_err());
            message_probe(endpoint, &wanted, &mut body).unwrap();
            assert_eq!(body["tool_choice"]["disable_parallel_tool_use"], false);
            let uri = "/v1/messages".parse().unwrap();
            let parsed = HostedTextRequest::parse(&uri, body.to_string().as_bytes()).unwrap();
            assert_eq!(parsed.http_features(), &wanted);
            assert_eq!(parsed.stream, stream);
        }
        let reply = json!({"stop_reason":"tool_use","content":[
            {"type":"redacted_thinking","data":"fixture"},
            {"type":"tool_use","name":"echo","id":"second","input":{"value":"SECOND"}},
            {"type":"tool_use","name":"echo","id":"first","input":{"value":"OK"}}
        ]});
        assert!(confirmed(wire, &wanted, &reply));
        assert!(!confirmed(
            wire,
            &[FunctionTools, ToolChoice].into(),
            &reply
        ));
        for (path, bad) in [
            ("/content/0/data", json!("")),
            ("/content/1/id", json!("first")),
            ("/content/1/input", json!({"value":"OK"})),
            ("/content/1/input", json!({"value":"SECOND","extra":1})),
            ("/content/2/name", json!("unexpected")),
            ("/content/2/id", json!("toolu_probe")),
            ("/content/2/type", json!("text")),
            ("/stop_reason", json!("end_turn")),
        ] {
            let mut altered = reply.clone();
            *altered.pointer_mut(path).unwrap() = bad;
            assert!(!confirmed(wire, &wanted, &altered), "{path}");
        }
    }

    #[test]
    fn image_and_schema_profiles_require_evidence_in_the_same_reply() {
        let wire = WireApi::Messages;
        for wanted in [
            BTreeSet::from([Images]),
            [StructuredOutput].into(),
            [Images, StructuredOutput].into(),
            [
                Images,
                StructuredOutput,
                FunctionTools,
                ToolChoice,
                Reasoning,
            ]
            .into(),
        ] {
            let mut body = hosted_probe_body(wire, "fixture", CHECK_INPUT, 2048, false);
            message_probe("https://api.anthropic.com/v1/messages", &wanted, &mut body).unwrap();
            let uri = "/v1/messages".parse().unwrap();
            let request = HostedTextRequest::parse(&uri, body.to_string().as_bytes()).unwrap();
            assert_eq!(request.http_features(), &wanted);
            assert_eq!(request.input_bytes >= 65536, wanted.contains(&Images));
            let expected = if wanted.contains(&Images) {
                "BLUE"
            } else {
                "OK"
            };
            let answer = if wanted.contains(&StructuredOutput) {
                json!({"value":expected}).to_string()
            } else {
                expected.into()
            };
            let mut reply =
                json!({"content":[{"type":"text","text":answer}],"stop_reason":"end_turn"});
            if wanted.contains(&FunctionTools) {
                assert!(!confirmed(wire, &wanted, &reply));
                reply["stop_reason"] = json!("tool_use");
                reply["content"].as_array_mut().unwrap().extend([
                    json!({"type":"thinking","signature":"test","thinking":""}),
                    json!({"type":"tool_use","name":"echo","input":{"value":expected},"id":"call"}),
                ]);
            }
            assert!(confirmed(wire, &wanted, &reply));
            for bad in [
                "OK",
                r#"{"value":"RED"}"#,
                r#"{"value":"OK","value":"BLUE"}"#,
            ] {
                reply["content"][0]["text"] = json!(bad);
                assert!(!confirmed(wire, &wanted, &reply));
            }
        }
    }

    #[test]
    fn native_features_need_the_requested_result_not_a_plain_text_success() {
        let endpoint = "https://api.anthropic.com/v1/messages";
        let wire = WireApi::Messages;
        let mut body = hosted_probe_body(wire, "fixture", CHECK_INPUT, 2048, false);
        for (url, invalid) in [
            (endpoint, [ToolChoice].into()),
            (endpoint, [MessageThreads].into()),
            ("https://other.test/v1/messages", [FunctionTools].into()),
        ] {
            assert!(message_probe(url, &invalid, &mut body).is_err());
        }
        let wanted = [FunctionTools, ToolChoice, Reasoning].into();
        message_probe(endpoint, &wanted, &mut body).unwrap();
        let uri = "/v1/messages".parse().unwrap();
        let request = HostedTextRequest::parse(&uri, body.to_string().as_bytes()).unwrap();
        assert_eq!(request.http_features(), &wanted);
        let mut result = json!({"stop_reason":"tool_use","content":[
            {"type":"text","text":"OK"},
            {"type":"tool_use","id":"toolu_answer","name":"echo","input":{"value":"OK"}}
        ]});
        assert!(!confirmed(wire, &wanted, &result));
        result["content"][0] = json!({"type":"thinking","signature":"synthetic","thinking":""});
        assert!(confirmed(wire, &wanted, &result));
        result["content"][1]["input"]["value"] = json!("wrong");
        assert!(!confirmed(wire, &wanted, &result));
    }
}
