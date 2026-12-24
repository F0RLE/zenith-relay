use super::codex_modes::CodexMode;
use super::is_managed_codex_client;
use crate::model_metadata::ReasoningMethod;
use crate::protocol::client_metadata::{TURN_METADATA_HEADER, parse_metadata_object};
use crate::protocol::request_controls::explicit_reasoning_effort;
use crate::runtime::AuthenticatedKey;
use crate::{GatewayRuntime, WireApi};
use axum::http::HeaderMap;
use serde_json::Value;

/// Compare latency only across like requests. Never key a runtime map by
/// untrusted effort strings, and don't confuse Codex's sentinel with Max.
pub(in crate::gateway) fn latency_reasoning(
    request: &Value,
    wire: WireApi,
) -> Option<crate::usage::ReasoningLevel> {
    use crate::usage::ReasoningLevel;
    if wire == WireApi::Responses {
        if let Some(mode) = codex_turn_mode(request) {
            return Some(mode.diagnostic_level());
        }
        if request
            .pointer("/reasoning/experimental/persistent")
            .is_some_and(Value::is_object)
        {
            return Some(ReasoningLevel::Persistent);
        }
    }
    if let Some(level) = explicit_reasoning_effort(request, wire) {
        return Some(ReasoningLevel::observed(level));
    }
    crate::usage::implicit_reasoning_effort(request, wire)
        .as_deref()
        .map(ReasoningLevel::observed)
}

/// Codex 0.177.1 sends `disabled` for fixed effort, not `persistent`.
/// Inspect the per-frame marker (a WebSocket handshake can span turns).
/// Neither a prompt, a tool name nor `disabled` alone selects this mode.
pub(in crate::gateway) fn codex_turn_mode(request: &Value) -> Option<CodexMode> {
    let metadata =
        parse_metadata_object(request["client_metadata"][TURN_METADATA_HEADER].as_str()?)?;
    let (mode, namespace, functions) = match metadata.get("reasoning_effort")?.as_str()? {
        "persistent"
            if explicit_reasoning_effort(request, WireApi::Responses) == Some("disabled")
                && request.pointer("/reasoning/experimental").is_none() =>
        {
            (CodexMode::Persistent, "clock", ["curr_time", "sleep"])
        }
        "ultra" => (
            CodexMode::Ultra,
            "collaboration",
            ["spawn_agent", "wait_agent"],
        ),
        _ => return None,
    };
    request["tools"]
        .as_array()?
        .iter()
        .any(|tool| {
            tool["type"] == "namespace"
                && tool["name"] == namespace
                && tool["tools"].as_array().is_some_and(|members| {
                    functions.iter().all(|name| {
                        members
                            .iter()
                            .any(|t| t["type"] == "function" && t["name"] == *name)
                    })
                })
        })
        .then_some(mode)
}

/// SIWC uses the public Responses contract, not Codex's private fixed-effort
/// sentinel. The hosted clock tracks the deadline; Codex's namespaced
/// functions (including sleep) remain client tools with their original IDs.
pub(in crate::gateway) fn prepare_siwc_codex_persistent(
    body: &mut Value,
    admitted_model: &str,
) -> bool {
    if body["model"] != admitted_model
        || !matches!(codex_turn_mode(body), Some(CodexMode::Persistent))
    {
        return false;
    }
    let reasoning = body["reasoning"].as_object_mut().expect("explicit effort");
    reasoning.remove("effort");
    reasoning.insert(
        "experimental".into(),
        serde_json::json!({"persistent":{"deadline":"24h"}}),
    );
    body["tools"]
        .as_array_mut()
        .expect("Codex clock namespace")
        .push(serde_json::json!({"type":"clock"}));
    true
}

/// Interpret managed-picker `none` as a placeholder for known thinking models
/// with unpublished controls. Preserve explicit controls and requests outside
/// Relay's managed picker.
pub(in crate::gateway) fn normalize_codex_reasoning_placeholder(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    headers: &HeaderMap,
    request: &mut Value,
) {
    if !is_managed_codex_client(headers)
        || explicit_reasoning_effort(request, WireApi::Responses) != Some("none")
    {
        return;
    }
    let Some(requested_model) = request.get("model").and_then(Value::as_str) else {
        return;
    };
    let decoded = crate::catalog::decode_codex_model_alias(requested_model);
    let display_model = decoded.as_deref().unwrap_or(requested_model);
    let Some(model) = runtime.resolve_model(key, display_model) else {
        return;
    };
    if decoded.is_none()
        && !crate::catalog::codex_model_uses_public_id(
            &model,
            !runtime
                .codex_model_native_responses_account_ids(key, display_model)
                .is_empty(),
        )
    {
        return;
    }
    let capabilities = runtime.model_capabilities(&model);
    if capabilities.reasoning != Some(true)
        || !matches!(
            capabilities.reasoning_method,
            None | Some(ReasoningMethod::Unknown)
        )
        || !runtime
            .client_reasoning_levels(
                key,
                &model,
                WireApi::Responses,
                request
                    .get("stream")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
            .is_empty()
    {
        return;
    }
    let Some(request_fields) = request.as_object_mut() else {
        return;
    };
    let Some(reasoning) = request_fields
        .get_mut("reasoning")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    reasoning.remove("effort");
    if reasoning.is_empty() {
        request_fields.remove("reasoning");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GatewayRuntimeOptions;
    use crate::gateway::request::tests::capability_test_runtime;
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use axum::http::HeaderValue;
    use serde_json::json;

    #[test]
    fn latency_classes_are_wire_specific_and_bounded() {
        use crate::usage::ReasoningLevel;
        let request = serde_json::json!({
            "reasoning":{"effort":"max"}, "reasoning_effort":"low",
            "thinking":{"type":"enabled","budget_tokens":8192},
            "generationConfig":{"thinkingConfig":{"thinkingLevel":"arbitrary"}}
        });
        for (wire, level) in [
            (WireApi::Responses, Some(ReasoningLevel::Max)),
            (WireApi::ChatCompletions, Some(ReasoningLevel::Low)),
            (WireApi::Messages, Some(ReasoningLevel::Medium)),
            (WireApi::Gemini, Some(ReasoningLevel::Other)),
            (WireApi::GeminiInteractions, None),
        ] {
            assert_eq!(latency_reasoning(&request, wire), level);
        }
    }

    #[test]
    fn codex_persistent_requires_the_current_turn_marker_sentinel_and_clock() {
        let original = json!({
            "model": "gpt-6.3-astra",
            "reasoning": {"effort":"disabled","summary":"auto"},
            "client_metadata": {"x-codex-turn-metadata": r#"{"reasoning_effort":"persistent"}"#},
            "tools": [{"type":"namespace","name":"clock","tools":[
                {"type":"function","name":"curr_time"},{"type":"function","name":"sleep"}
            ]}]
        });
        assert!(matches!(
            codex_turn_mode(&original),
            Some(CodexMode::Persistent)
        ));
        assert_eq!(
            latency_reasoning(&original, WireApi::Responses),
            Some(crate::usage::ReasoningLevel::Persistent)
        );
        let model = "gpt-6.3-astra";
        let marker = "/client_metadata/x-codex-turn-metadata";
        for (path, replacement) in [
            (marker, Value::Null),
            (marker, json!("not json")),
            (
                marker,
                json!(format!(
                    r#"{{"reasoning_effort":"persistent"{} }}"#,
                    " ".repeat(8192)
                )),
            ),
            (marker, json!(r#"{"reasoning_effort":"max"}"#)),
            ("/reasoning/effort", json!("max")),
            ("/reasoning/effort", json!("none")),
            ("/tools/0/name", json!("unrelated")),
            ("/tools/0/tools/1/type", json!("custom")),
            ("/tools", json!([])),
            ("/model", json!("vendor/gpt-6.3-astra")),
            (
                "/reasoning",
                json!({"effort":"disabled","experimental":{"persistent":false}}),
            ),
        ] {
            let mut request = original.clone();
            *request.pointer_mut(path).unwrap() = replacement;
            let expected = request.clone();
            prepare_siwc_codex_persistent(&mut request, model);
            assert_eq!(request, expected, "{path}");
        }
        let mut translated = original;
        prepare_siwc_codex_persistent(&mut translated, model);
        assert!(translated.pointer("/reasoning/effort").is_none());
        assert_eq!(translated["reasoning"]["summary"], "auto");
        prepare_siwc_codex_persistent(&mut translated, model);
        assert_eq!(translated["tools"].as_array().unwrap().len(), 2);
    }

    fn runtime() -> GatewayRuntime {
        let catalog = ModelMetadataCatalog::from_models_dev_json(&json!({
            "vendor/fixed-thinking": {"reasoning": true},
            "another-provider/automatic": {"reasoning": true, "reasoning_method": "unknown"},
            "vendor/adjustable": {"reasoning": true, "reasoning_effort_levels": ["low", "high"]},
            "vendor/toggle": {"reasoning": true, "reasoning_method": "toggle"},
            "vendor/plain": {"reasoning": false}
        }).to_string()).unwrap();
        capability_test_runtime(
            &[
                "vendor/fixed-thinking",
                "another-provider/automatic",
                "vendor/adjustable",
                "vendor/toggle",
                "vendor/plain",
                "vendor/unknown",
            ],
            GatewayRuntimeOptions {
                model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(catalog)),
                ..GatewayRuntimeOptions::default()
            },
        )
    }

    #[test]
    fn codex_placeholder_uses_catalog_evidence_and_preserves_other_fields() {
        let runtime = runtime();
        let key = runtime
            .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
        for model in ["vendor/fixed-thinking", "another-provider/automatic"] {
            for reasoning in [
                json!({"effort":"none"}),
                json!({"effort":"none", "summary":"auto"}),
            ] {
                let mut request = json!({"model":crate::codex_model_alias(model), "input":"hello", "reasoning":reasoning});
                let mut expected = request.clone();
                expected["reasoning"]
                    .as_object_mut()
                    .unwrap()
                    .remove("effort");
                if expected["reasoning"].as_object().unwrap().is_empty() {
                    expected.as_object_mut().unwrap().remove("reasoning");
                }
                normalize_codex_reasoning_placeholder(&runtime, &key, &headers, &mut request);
                assert_eq!(request, expected);
            }
        }
    }

    #[test]
    fn codex_placeholder_does_not_override_explicit_controls_or_unknown_models() {
        let runtime = runtime();
        let key = runtime
            .authenticate(Some(&HeaderValue::from_static("Bearer secret")))
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
        for model in [
            "vendor/adjustable",
            "vendor/toggle",
            "vendor/plain",
            "vendor/unknown",
        ] {
            let mut request =
                json!({"model":crate::codex_model_alias(model), "reasoning":{"effort":"none"}});
            let original = request.clone();
            normalize_codex_reasoning_placeholder(&runtime, &key, &headers, &mut request);
            assert_eq!(request, original, "{model}");
        }
        for (model, effort, managed) in [
            ("vendor/fixed-thinking".to_string(), "none", true),
            (
                crate::codex_model_alias("vendor/fixed-thinking"),
                "high",
                true,
            ),
            (
                crate::codex_model_alias("vendor/fixed-thinking"),
                "none",
                false,
            ),
        ] {
            let mut request = json!({"model":model, "reasoning":{"effort":effort}});
            let original = request.clone();
            let client_headers = if managed {
                headers.clone()
            } else {
                HeaderMap::new()
            };
            normalize_codex_reasoning_placeholder(&runtime, &key, &client_headers, &mut request);
            assert_eq!(request, original);
        }
    }
}
