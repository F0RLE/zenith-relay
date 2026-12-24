use super::{
    CapabilityOrigin, CapabilityStatus, ModelEndpointCapability, ProtocolFeature, ProviderSource,
    SourceConnector, SourceProtocolBinding, WireApi,
};
use crate::protocol::{completion::ResponseCompletion, response_text};
use crate::scheduler::refresh::http::{HttpClass, ManagementHttpScope};
use crate::{Error, Result, error_codes, transport::collect_limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PROBE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceProbeInput {
    pub model_id: String,
    pub wire_api: WireApi,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProbeResult {
    pub capability: ModelEndpointCapability,
    pub revision: u64,
    pub http_status: Option<u16>,
    pub error_code: Option<String>,
}

/// This operation is called only by an explicit management action. It never
/// accepts a user prompt, follows redirects, or returns upstream response data.
pub async fn probe_source_generation(
    source: &ProviderSource,
    probe_input: &SourceProbeInput,
) -> Result<SourceProbeResult> {
    probe_source_generation_with_scope(source, probe_input, ManagementHttpScope::default()).await
}

pub async fn probe_source_generation_with_scope(
    source: &ProviderSource,
    probe_input: &SourceProbeInput,
    scope: ManagementHttpScope,
) -> Result<SourceProbeResult> {
    source.validate()?;
    let model_id = source
        .models
        .iter()
        .find(|model| model.eq_ignore_ascii_case(probe_input.model_id.trim()))
        .ok_or_else(|| Error::Validation("probe model must belong to the source catalog".into()))?;
    let binding =
        SourceProtocolBinding::legacy(probe_input.wire_api, std::slice::from_ref(model_id));
    let connector = SourceConnector::new(source, std::slice::from_ref(&binding))?;
    let endpoint = connector
        .endpoint(binding.key(), model_id, false)
        .ok_or_else(|| Error::Validation("probe endpoint is invalid".into()))?;
    let client = connector.management_client(Duration::from_secs(5), PROBE_TIMEOUT)?;
    let (header, authorization) = connector.authorization_for_binding(&binding);
    let probe_request = client
        .post(endpoint)
        .headers(connector.protocol_headers_for_binding(&binding))
        .json(&text_probe_body(
            probe_input.wire_api,
            model_id,
            "Reply with OK.",
            64,
            false,
        ));
    let mut probe_result = SourceProbeResult {
        capability: ModelEndpointCapability {
            model_id: model_id.clone(),
            upstream_wire_api: probe_input.wire_api,
            status: CapabilityStatus::Unknown,
            origin: CapabilityOrigin::GenerationProbe,
            checked_at_ms: crate::unix_time_ms(),
            features: BTreeMap::new(),
            reasoning_efforts: vec![],
            token_limits: Default::default(),
            service_tiers: None,
        },
        revision: probe_input.expected_revision,
        http_status: None,
        error_code: Some(error_codes::SOURCE_PROBE_UNAVAILABLE.into()),
    };
    let exchange = async {
        let (probe_request, decoder) = match connector.rpc() {
            Some(rpc) => {
                let (request, decoder) = rpc
                    .prepare(probe_request, model_id)
                    .map_err(|_| Error::Validation("unsupported probe request".into()))?;
                (request, Some(decoder))
            }
            None => (probe_request, None),
        };
        let (probe_response, permit) = scope
            .send(
                &client,
                probe_request.header(header, authorization),
                HttpClass::Ordinary,
            )
            .await
            .map_err(|_| Error::ManagementHttpUnavailable)?;
        let status = probe_response.status();
        let probe_response = match decoder {
            Some(decoder) => decoder.response(probe_response),
            None => probe_response,
        };
        let response_body = collect_limited(probe_response, MAX_PROBE_BYTES).await?;
        drop(permit);
        Ok::<_, Error>((status, response_body))
    };
    if let Ok(Ok((status, response_body))) = tokio::time::timeout(PROBE_TIMEOUT, exchange).await {
        probe_result.http_status = Some(status.as_u16());
        if status.is_success() {
            let has_valid_text = serde_json::from_slice::<Value>(&response_body)
                .ok()
                .is_some_and(|response_json| {
                    valid_text_response(probe_input.wire_api, &response_json)
                });
            if has_valid_text {
                probe_result.capability.status = CapabilityStatus::Confirmed;
                probe_result
                    .capability
                    .features
                    .insert(ProtocolFeature::Text, CapabilityStatus::Confirmed);
                probe_result.error_code = None;
            } else {
                probe_result.error_code = Some(error_codes::SOURCE_PROBE_INVALID_RESPONSE.into());
            }
        } else if matches!(status.as_u16(), 404 | 405) {
            probe_result.capability.status = CapabilityStatus::Unsupported;
            probe_result.error_code = Some(error_codes::SOURCE_PROBE_UNSUPPORTED.into());
        }
    }
    probe_result.capability.checked_at_ms = crate::unix_time_ms();
    Ok(probe_result)
}

pub(crate) fn text_probe_body(
    protocol: WireApi,
    model: &str,
    input: &str,
    cap: i32,
    stream: bool,
) -> Value {
    match protocol {
        WireApi::GeminiInteractions => json!({
            "model":model,"input":input,"generation_config":{"max_output_tokens":cap},
            "store":false,"stream":stream
        }),
        WireApi::Responses => json!({
            "model":model,"input":input,"max_output_tokens":cap,"stream":stream,"store":false
        }),
        WireApi::ChatCompletions | WireApi::Messages => json!({
            "model":model,"messages":[{"role":"user","content":input}],"max_tokens":cap,"stream":stream
        }),
        WireApi::Gemini => json!({
            "contents":[{"role":"user","parts":[{"text":input}]}],"generationConfig":{"maxOutputTokens":cap}
        }),
    }
}

fn valid_text_response(protocol: WireApi, response_json: &Value) -> bool {
    if !response_json["error"].is_null() {
        return false;
    }
    match protocol {
        WireApi::GeminiInteractions => {
            ResponseCompletion::for_protocol(protocol, response_json)
                == ResponseCompletion::Completed
                && response_text::interactions_has_text(response_json)
        }
        WireApi::Responses => {
            response_json["status"] == "completed"
                && response_text::responses_has_text(response_json, None)
        }
        WireApi::ChatCompletions => {
            response_json
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                == Some("stop")
                && response_text::chat_has_text(response_json)
        }
        WireApi::Messages => {
            response_json["type"] == "message"
                && response_json["stop_reason"] == "end_turn"
                && response_text::messages_has_text(response_json)
        }
        WireApi::Gemini => {
            response_json
                .pointer("/candidates/0/finishReason")
                .and_then(Value::as_str)
                == Some("STOP")
                && response_text::gemini_has_text(response_json)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};

    #[test]
    fn interactions_probe_preserves_its_stateless_request_shape() {
        assert_eq!(
            text_probe_body(WireApi::GeminiInteractions, "test-model", "Text", 17, false),
            json!({
                "model":"test-model","input":"Text","generation_config":{"max_output_tokens":17},
                "store":false,"stream":false
            })
        );
    }

    #[tokio::test]
    async fn confirms_only_text_and_keeps_auth_and_transient_failures_unknown() {
        for status in [200, 401, 403, 429, 500, 503, 404, 405] {
            let app = Router::new().route("/v1/chat/completions", post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["max_tokens"], 64);
                assert_eq!(body["messages"][0]["content"], "Reply with OK.");
                (axum::http::StatusCode::from_u16(status).unwrap(), Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"OK"}}]})))
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let source = ProviderSource {
                id: "probe-test".into(),
                name: "Probe test".into(),
                base_url: format!("http://{address}/v1"),
                api_key: "synthetic-test-key".into(),
                wire_api: WireApi::ChatCompletions,
                models: vec!["test-model".into()],
                proxy_url: None,
            };
            let input = SourceProbeInput {
                model_id: "test-model".into(),
                wire_api: WireApi::ChatCompletions,
                expected_revision: 3,
            };
            let probe_result = probe_source_generation(&source, &input).await.unwrap();
            assert_eq!(
                probe_result.capability.status,
                match status {
                    200 => CapabilityStatus::Confirmed,
                    404 | 405 => CapabilityStatus::Unsupported,
                    _ => CapabilityStatus::Unknown,
                }
            );
            assert!(
                !probe_result
                    .capability
                    .features
                    .contains_key(&ProtocolFeature::Streaming)
            );
            assert_eq!(probe_result.revision, 3);
            server.abort();
        }
    }

    #[test]
    fn arbitrary_json_and_incomplete_responses_never_confirm_a_route() {
        for protocol in WireApi::ALL {
            assert!(!valid_text_response(
                protocol,
                &json!({"data":[{"id":"model"}]})
            ));
            assert!(!valid_text_response(protocol, &json!({})));
        }
        assert!(!valid_text_response(
            WireApi::Responses,
            &json!({"status":"incomplete","output":[]})
        ));
    }

    #[test]
    fn text_probes_require_the_expected_stop_and_nonblank_text() {
        for (wire, stop, wrong_stop, text, mut body) in [
            (
                WireApi::Responses,
                "/status",
                "incomplete",
                "/output/0/content/0/text",
                json!({"status":"completed","output":[
                    {"type":"message","content":[{"type":"output_text","text":"OK"}]}
                ]}),
            ),
            (
                WireApi::Messages,
                "/stop_reason",
                "stop_sequence",
                "/content/0/text",
                json!({"type":"message","stop_reason":"end_turn","content":[
                    {"type":"text","text":"OK"}
                ]}),
            ),
            (
                WireApi::Gemini,
                "/candidates/0/finishReason",
                "MAX_TOKENS",
                "/candidates/0/content/parts/1/text",
                json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
                    {"thought":true,"text":"Fixture thought"},{"text":"OK"}
                ]}}]}),
            ),
        ] {
            assert!(valid_text_response(wire, &body), "{wire:?}");
            body["error"] = json!({"message":"fixture error"});
            assert!(!valid_text_response(wire, &body), "{wire:?}");
            body["error"] = Value::Null;
            *body.pointer_mut(text).unwrap() = json!(" \t\n");
            assert!(!valid_text_response(wire, &body), "{wire:?}");
            *body.pointer_mut(text).unwrap() = json!("OK");
            *body.pointer_mut(stop).unwrap() = json!(wrong_stop);
            assert!(!valid_text_response(wire, &body), "{wire:?}");
        }
    }

    #[test]
    fn interactions_probes_accept_model_steps_and_legacy_text() {
        for body in [
            json!({"status":"completed","steps":[
                {"type":"model_output","content":[{"type":"text","text":"OK"}]}
            ]}),
            json!({"interaction":{"status":"completed","outputs":[{"type":"text","text":"OK"}]}}),
        ] {
            assert!(valid_text_response(WireApi::GeminiInteractions, &body));
        }
    }
}
