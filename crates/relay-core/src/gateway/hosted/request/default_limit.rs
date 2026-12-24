use super::{Uri, Value, WireApi};
use crate::{gateway::request::latency_reasoning, usage::ReasoningLevel};

/// Only fill an absent field. Invalid fields (including JSON null) must
/// reach the normal protocol validator unchanged, as must cache prewarms.
pub(super) fn fill(
    uri: &Uri,
    value: &mut Value,
    choose: impl FnOnce(WireApi, &str, bool, Option<ReasoningLevel>) -> u32,
) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let mut model = value["model"].as_str();
    let mut stream = value["stream"] == true;
    let (wire, config, field) = match uri.path() {
        "/v1/responses" if value["prompt_cache_options"]["prewarm"] != true => {
            (WireApi::Responses, None, "max_output_tokens")
        }
        "/v1/chat/completions" if !fields.contains_key("max_tokens") => {
            (WireApi::ChatCompletions, None, "max_completion_tokens")
        }
        "/v1/messages" => (WireApi::Messages, None, "max_tokens"),
        "/v1/interactions" | "/v1beta/interactions" => (
            WireApi::GeminiInteractions,
            Some("generation_config"),
            "max_output_tokens",
        ),
        path => {
            // A Gemini decode token resumes the original *total* budget.
            // A fresh forecast cannot recover that budget or raise it.
            if fields.contains_key("continuationToken") {
                return false;
            }
            let Some((name, action)) = path
                .strip_prefix("/v1beta/models/")
                .and_then(|tail| tail.split_once(':'))
            else {
                return false;
            };
            model = Some(name);
            stream = action == "streamGenerateContent";
            (WireApi::Gemini, Some("generationConfig"), "maxOutputTokens")
        }
    };
    let Some(model) = model.filter(|m| crate::is_hosted_model_id(m)) else {
        return false;
    };
    if let Some(parent) = config {
        if fields
            .get(parent)
            .is_some_and(|v| !v.is_object() || v.get(field).is_some())
        {
            return false;
        }
    } else if fields.contains_key(field) {
        return false;
    }
    let cap = choose(wire, model, stream, latency_reasoning(value, wire));
    let target = match config {
        Some(key) => &mut value[key],
        None => value,
    };
    target[field] = cap.into();
    true
}

#[cfg(test)]
mod tests {
    use super::super::{HostedTextRequest, hosted_probe_body, hosted_text_path};
    use super::*;
    use axum::http::HeaderMap;
    use ring::hmac;

    #[test]
    fn default_is_bound_to_every_http_wire_without_overwriting_limits() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[1; 32]);
        for wire in WireApi::ALL_NATIVE {
            for stream in [false, true] {
                let uri = hosted_text_path(wire, "sample", stream)
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = hosted_probe_body(wire, "sample", "Hello", 91, stream);
                let parse = |value: &Value| {
                    HostedTextRequest::parse_http_with_default(
                        &uri,
                        &serde_json::to_vec(value).unwrap(),
                        &key,
                        &HeaderMap::new(),
                        |api, model, streaming, _| {
                            assert_eq!((api, model, streaming), (wire, "sample", stream));
                            57
                        },
                    )
                };
                let (explicit, applied) = parse(&body).unwrap();
                assert!(!applied);
                assert_eq!(explicit.max_output_tokens, 91);
                let (object, field) = match wire {
                    WireApi::Responses => (&mut body, "max_output_tokens"),
                    WireApi::Messages => (&mut body, "max_tokens"),
                    WireApi::ChatCompletions => (&mut body, "max_completion_tokens"),
                    WireApi::Gemini => (&mut body["generationConfig"], "maxOutputTokens"),
                    WireApi::GeminiInteractions => {
                        (&mut body["generation_config"], "max_output_tokens")
                    }
                };
                object.as_object_mut().unwrap().shift_remove(field).unwrap();
                let (adaptive, applied) = parse(&body).unwrap();
                assert!(applied);
                assert_eq!(adaptive.max_output_tokens, 57);
                let replay = HostedTextRequest::parse_for_key(&uri, adaptive.body(), &key).unwrap();
                assert_eq!(replay.max_output_tokens, 57);
            }
        }
    }

    #[test]
    fn invalid_or_explicit_limits_and_prewarm_are_never_repaired() {
        for (path, mut body) in [
            (
                "/v1/responses",
                serde_json::json!({"model":"m","max_output_tokens":null}),
            ),
            (
                "/v1/responses",
                serde_json::json!({"model":"m","prompt_cache_options":{"prewarm":true}}),
            ),
            (
                "/v1/chat/completions",
                serde_json::json!({"model":"m","max_tokens":0}),
            ),
            (
                "/v1/messages",
                serde_json::json!({"model":"m","max_tokens":0}),
            ),
            (
                "/v1beta/models/m:generateContent",
                serde_json::json!({"generationConfig":null}),
            ),
            (
                "/v1beta/models/m:streamGenerateContent?alt=sse",
                serde_json::json!({"continuationToken":"fixture"}),
            ),
        ] {
            assert!(!fill(
                &path.parse().unwrap(),
                &mut body,
                |_, _, _, _| unreachable!()
            ));
        }
    }
}
