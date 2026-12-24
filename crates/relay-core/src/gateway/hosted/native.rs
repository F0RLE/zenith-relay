use super::{
    ResponseCompletion,
    meter::{HostedUsage, counter, counter_value, messages_usage},
};
use crate::WireApi;
use crate::protocol::{
    interactions, response_text,
    token_counts::{GeminiTokenFields, cache_write, output_with_reasoning},
};
use serde_json::{Map, Value};

type Usage = [Option<i64>; 3];
const UNKNOWN: Usage = [None; 3];

pub(super) fn gemini_counts(metadata: &Value) -> Option<Usage> {
    let usage = metadata.as_object()?;
    let fields = GeminiTokenFields::read(metadata);
    let input = counter_value(fields.input)?;
    let cached = counter_value(fields.cached)?;
    if input.is_some_and(|input| cached.unwrap_or(0) > input)
        || counter(usage, "toolUsePromptTokenCount")?.unwrap_or(0) != 0
        || [
            "promptTokensDetails",
            "cacheTokensDetails",
            "candidatesTokensDetails",
        ]
        .iter()
        .filter_map(|field| usage.get(*field).filter(|v| !v.is_null()))
        .any(|details| {
            details
                .as_array()
                .is_none_or(|items| items.iter().any(|item| item["modality"] != "TEXT"))
        })
    {
        return None;
    }
    let candidates = counter_value(fields.candidates)?;
    let thoughts = counter_value(fields.thoughts)?;
    let total = counter_value(fields.total)?;
    let generated = output_with_reasoning(
        Some(candidates.unwrap_or_default().cast_unsigned()),
        thoughts.map(i64::cast_unsigned),
    )
    .and_then(|n| i64::try_from(n).ok())?;
    if input
        .zip(total)
        .is_some_and(|(i, t)| i.checked_add(generated) != Some(t))
    {
        return None;
    }
    let output = (candidates.is_some() || thoughts.is_some() || input.zip(total).is_some())
        .then_some(generated);
    Some([input, cached, output])
}

pub(super) fn gemini_usage(usage: &Value) -> HostedUsage {
    HostedUsage::without_writes(gemini_counts(usage).unwrap_or(UNKNOWN))
}

#[derive(Default)]
pub(super) struct MessagesUsage(Value);

impl MessagesUsage {
    pub(super) fn observe(&mut self, usage: &Value) -> Option<HostedUsage> {
        if self.0.is_null() {
            self.0 = Value::Object(Map::new());
        }
        let merged = self.0.as_object_mut()?;
        for (field, value) in usage.as_object()? {
            if !value.is_null() {
                merged.insert(field.clone(), value.clone());
            }
        }
        messages_usage(&self.0)
    }
}

pub(super) fn message_identity(value: &Value) -> Option<()> {
    (value["type"] == "message"
        && value["role"] == "assistant"
        && crate::is_ascii_token(value["id"].as_str()?, 256)
        // A provider can resolve a published model alias to its versioned ID.
        && crate::is_ascii_token(value["model"].as_str()?, 128))
    .then_some(())
}

pub(super) fn gemini_shape(value: &Value) -> Option<()> {
    gemini_reply(value, None)
}

pub(super) fn gemini_reply(value: &Value, conversion: Option<(&str, bool)>) -> Option<()> {
    if !value.is_object()
        || value.get("error").is_some_and(|v| !v.is_null())
        || value.get("response").is_some()
        || conversion.is_some_and(|(model, _)| {
            ["model", "modelVersion"]
                .iter()
                .any(|field| value.get(*field).is_some_and(|v| v != model))
        })
    {
        return None;
    }
    if let Some(candidates) = value.get("candidates") {
        let candidates = candidates.as_array()?;
        if candidates.len() > 1
            || candidates
                .first()
                .and_then(|c| c.get("index"))
                .is_some_and(|v| v.as_u64() != Some(0))
        {
            return None;
        }
        if let Some(parts) = candidates.first().and_then(|c| c.pointer("/content/parts")) {
            for part in parts.as_array()? {
                // The adapter verifies the declared name and complete arguments.
                // This exception must never widen native text-only admission.
                if conversion.is_some_and(|(_, tools)| tools) && part["functionCall"].is_object() {
                    if !part
                        .as_object()?
                        .keys()
                        .all(|k| matches!(k.as_str(), "functionCall" | "thoughtSignature"))
                        || part.get("thoughtSignature").is_some_and(|v| !v.is_string())
                    {
                        return None;
                    }
                    continue;
                }
                // Retain native metadata on text and signature frames, not
                // an unrequested media payload or executable tool part.
                if !(part["text"].is_string() || part["thoughtSignature"].is_string())
                    || [
                        "inlineData",
                        "fileData",
                        "functionCall",
                        "functionResponse",
                        "executableCode",
                        "codeExecutionResult",
                        "toolCall",
                        "toolResponse",
                    ]
                    .iter()
                    .any(|field| part.get(*field).is_some_and(|v| !v.is_null()))
                {
                    return None;
                }
            }
        }
    }
    Some(())
}

pub(super) fn validate_reply(wire: WireApi, value: &Value, converted_tools: bool) -> Option<()> {
    if value.get("response").is_some() || !value["error"].is_null() {
        return None;
    }
    match wire {
        WireApi::Messages => message_identity(value),
        WireApi::Gemini => gemini_shape(value),
        WireApi::ChatCompletions => {
            chat_identity(value, "chat.completion")?;
            let [choice] = value["choices"].as_array()?.as_slice() else {
                return None;
            };
            let message = &choice["message"];
            let calls = chat_part(message, converted_tools)?;
            (choice["index"].as_u64() == Some(0)
                && message["role"] == "assistant"
                && choice["finish_reason"] != "function_call"
                && (choice["finish_reason"] == "tool_calls") == calls)
                .then_some(())
        }
        WireApi::GeminiInteractions if value["event_type"].is_null() => {
            interaction_identity(value)?;
            interaction_reply_shape(interactions::resource(value), converted_tools)
        }
        _ => None,
    }
}

pub(super) fn chat_identity<'a>(value: &'a Value, object: &str) -> Option<(&'a str, &'a str)> {
    let id = value["id"].as_str()?;
    let model = value["model"].as_str()?;
    (value["object"] == object
        && value["error"].is_null()
        && crate::is_ascii_token(id, 256)
        && crate::is_hosted_model_id(model))
    .then_some((id, model))
}

// The adapter validates the function name, ID and assembled arguments
// against the request. Native Chat remains strictly text-only.
pub(super) fn chat_part(value: &Value, allow_tools: bool) -> Option<bool> {
    value.as_object()?;
    let calls = !value["tool_calls"].is_null();
    (["content", "refusal", "reasoning_content", "reasoning"]
        .iter()
        .all(|field| value[*field].is_null() || value[*field].is_string())
        && value["function_call"].is_null()
        && value["audio"].is_null()
        && (!calls || allow_tools && !value["tool_calls"].as_array()?.is_empty()))
    .then_some(calls)
}

pub(super) fn chat_counts(value: &Value, kimi: bool) -> Option<Usage> {
    let usage = value.as_object()?;
    let input = counter(usage, "prompt_tokens")?;
    // Chat completion_tokens already includes reasoning.
    let output = counter(usage, "completion_tokens")?;
    let total = counter(usage, "total_tokens")?;
    let prompt_details = value
        .get(cache_write::CHAT_INPUT_DETAILS)
        .filter(|v| !v.is_null());
    let completion_details = value
        .get("completion_tokens_details")
        .filter(|v| !v.is_null());
    let mut cached = None;
    if let Some(details) = prompt_details {
        let fields = details.as_object()?;
        cached = counter(fields, "cached_tokens")?;
        if counter(fields, "audio_tokens")?.unwrap_or(0) != 0
            || counter(fields, cache_write::RESPONSES.total_field)?.unwrap_or(0) != 0
        {
            return None;
        }
    }
    // Kimi can report a flat cache count. Never bill from contradictory
    // evidence, or trust a vendor alias on a different supplier's route.
    if kimi && let Some(flat) = counter(usage, "cached_tokens")? {
        if cached.is_some_and(|nested| nested != flat) {
            return None;
        }
        cached = Some(flat);
    }
    if let Some(details) = completion_details {
        let fields = details.as_object()?;
        if counter(fields, "audio_tokens")?.unwrap_or(0) != 0
            || output.is_some_and(|n| {
                fields.get("reasoning_tokens").is_some_and(|v| {
                    !v.is_null()
                        && v.as_i64()
                            .is_none_or(|reasoning| !(0..=n).contains(&reasoning))
                })
            })
        {
            return None;
        }
    }
    if counter(usage, cache_write::RESPONSES.total_field)?.unwrap_or(0) != 0
        || input.is_some_and(|n| cached.unwrap_or(0) > n)
        || input
            .zip(output)
            .zip(total)
            .is_some_and(|((i, o), total)| i.checked_add(o) != Some(total))
    {
        return None;
    }
    Some([input, cached, output])
}

pub(super) fn interaction_identity(value: &Value) -> Option<&str> {
    let resource = interactions::resource(value);
    let id = resource["id"].as_str()?;
    if value["error"].is_null()
        && crate::is_ascii_token(id, 4096)
        && (resource["model"].is_null()
            || resource["model"]
                .as_str()
                .is_some_and(crate::is_hosted_bare_model_id))
        && resource["agent"].is_null()
    {
        Some(id)
    } else {
        None
    }
}

pub(super) fn text_interaction_content(value: &Value) -> bool {
    value.as_array().is_some_and(|parts| {
        parts
            .iter()
            .all(|part| part["type"] == "text" && part["text"].is_string())
    })
}

pub(super) fn text_interaction_step(step: &Value) -> bool {
    match step["type"].as_str() {
        Some("model_output") => {
            step["content"].is_null() || text_interaction_content(&step["content"])
        }
        Some("thought") => step["summary"].is_null() || text_interaction_content(&step["summary"]),
        Some("text") => step["text"].is_string(),
        _ => false,
    }
}

pub(super) fn interaction_reply_shape(resource: &Value, tools: bool) -> Option<()> {
    // A converted call is validated against the original request by the adapter.
    // Native text traffic must not expose any executable step.
    ((tools || resource["status"] != "requires_action")
        && interactions::output(resource).is_none_or(|steps| {
            steps.as_array().is_some_and(|steps| {
                steps.iter().all(|step| {
                    text_interaction_step(step) || (tools && step["type"] == "function_call")
                })
            })
        }))
    .then_some(())
}

pub(super) fn interaction_counts(value: &Value) -> Option<Usage> {
    let usage = value.as_object()?;
    let input = counter(usage, "total_input_tokens")?;
    let cached = counter(usage, "total_cached_tokens")?;
    let output = counter(usage, "total_output_tokens")?;
    let thoughts = counter(usage, "total_thought_tokens")?.unwrap_or(0);
    let total = counter(usage, "total_tokens")?;
    if input.is_some_and(|n| cached.unwrap_or(0) > n)
        || counter(usage, "total_tool_use_tokens")?.unwrap_or(0) != 0
        || usage
            .get("grounding_tool_count")
            .is_some_and(|count| !count.is_null() && !count.as_array().is_some_and(Vec::is_empty))
        || [
            "input_tokens_by_modality",
            "output_tokens_by_modality",
            "cached_tokens_by_modality",
            "tool_use_tokens_by_modality",
        ]
        .iter()
        .filter_map(|field| usage.get(*field))
        .any(|parts| {
            !parts.is_null()
                && !parts
                    .as_array()
                    .is_some_and(|parts| parts.iter().all(|part| part["modality"] == "text"))
        })
    {
        return None;
    }
    // Interactions reports thoughts separately from answer tokens.
    let generated = output.unwrap_or(0).checked_add(thoughts)?;
    if input
        .zip(total)
        .is_some_and(|(i, t)| i.checked_add(generated) != Some(t))
    {
        return None;
    }
    let output = (output.is_some() || input.zip(total).is_some()).then_some(generated);
    Some([input, cached, output])
}

pub(super) fn prewarm_completion(
    wire: WireApi,
    value: &Value,
    usage: HostedUsage,
) -> ResponseCompletion {
    let output = match wire {
        WireApi::Responses
            if value["status"] == "completed"
                && value
                    .pointer("/usage/output_tokens_details/reasoning_tokens")
                    .is_none_or(|n| n.as_u64() == Some(0)) =>
        {
            &value["output"]
        }
        // For max_tokens=0 this stop is the intended result, not truncated output.
        WireApi::Messages if value["stop_reason"] == "max_tokens" => &value["content"],
        _ => return ResponseCompletion::Invalid,
    };
    if value.get("response").is_none()
        && value["error"].is_null()
        && output.as_array().is_some_and(Vec::is_empty)
        && usage.billable()[2] == Some(0)
    {
        ResponseCompletion::Completed
    } else {
        ResponseCompletion::Invalid
    }
}

pub fn hosted_has_text(wire: WireApi, value: &Value) -> bool {
    match wire {
        WireApi::Messages => response_text::messages_has_text(value),
        WireApi::Gemini => response_text::gemini_has_text(value),
        WireApi::Responses => response_text::responses_has_text(value, Some("assistant")),
        WireApi::ChatCompletions => response_text::chat_has_text(value),
        WireApi::GeminiInteractions => response_text::interactions_has_text(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn responses_qualification_requires_assistant_text() {
        let mut body = json!({"output":[
            {"type":"message","content":[{"type":"output_text","text":"OK"}]}
        ]});
        assert!(!hosted_has_text(WireApi::Responses, &body));
        body["output"][0]["role"] = json!("user");
        assert!(!hosted_has_text(WireApi::Responses, &body));
        body["output"][0]["role"] = json!("assistant");
        assert!(hosted_has_text(WireApi::Responses, &body));
        body["output"][0]["content"][0]["type"] = json!("refusal");
        assert!(!hosted_has_text(WireApi::Responses, &body));
    }

    #[test]
    fn prewarm_completes_only_with_empty_output_and_confirmed_zero() {
        let mut claude =
            json!({"stop_reason":"max_tokens","content":[],"usage":{"output_tokens":0}});
        let inspect = |claude: &Value| {
            prewarm_completion(
                WireApi::Messages,
                claude,
                messages_usage(&claude["usage"]).unwrap(),
            )
        };
        assert_eq!(inspect(&claude), ResponseCompletion::Completed);
        for usage in [json!({}), json!({"output_tokens":1})] {
            claude["usage"] = usage;
            assert_eq!(inspect(&claude), ResponseCompletion::Invalid);
        }

        let mut responses = json!({"status":"completed","output":[],"usage":{"output_tokens":0}});
        let inspect = |responses: &Value| {
            prewarm_completion(
                WireApi::Responses,
                responses,
                super::super::response_usage(responses),
            )
        };
        assert_eq!(inspect(&responses), ResponseCompletion::Completed);
        responses["output"] = json!([{"type":"message","content":[]}]);
        assert_eq!(inspect(&responses), ResponseCompletion::Invalid);
        responses["output"] = json!([]);
        responses["usage"]["output_tokens_details"] = json!({"reasoning_tokens":1});
        assert_eq!(inspect(&responses), ResponseCompletion::Invalid);
    }

    #[test]
    fn native_usage_distinguishes_cache_and_thoughts() {
        assert_eq!(
            messages_usage(
                &json!({"input_tokens":3,"cache_read_input_tokens":5,"output_tokens":2})
            )
            .unwrap()
            .billable(),
            [Some(8), Some(5), Some(2)]
        );
        assert_eq!(
            messages_usage(
                &json!({"input_tokens":3,"cache_read_input_tokens":-1,"output_tokens":2})
            )
            .unwrap()
            .billable(),
            [None, None, Some(2)]
        );
        assert_eq!(
            gemini_usage(&json!({"promptTokenCount":8,"cachedContentTokenCount":5,
            "candidatesTokenCount":2,"thoughtsTokenCount":4,"totalTokenCount":14}))
            .billable(),
            [Some(8), Some(5), Some(6)]
        );
        assert_eq!(
            gemini_usage(
                &json!({"promptTokenCount":8,"cachedContentTokenCount":9,"totalTokenCount":8})
            )
            .billable(),
            UNKNOWN
        );
        assert_eq!(
            gemini_usage(
                &json!({"promptTokenCount":8,"thoughtsTokenCount":4,"totalTokenCount":15})
            )
            .billable(),
            UNKNOWN
        );
        assert_eq!(
            gemini_usage(&json!({"promptTokenCount":8,"totalTokenCount":8})).billable(),
            [Some(8), Some(0), Some(0)]
        );
        assert_eq!(
            gemini_usage(&json!({"promptTokenCount":8})).billable(),
            [Some(8), Some(0), None]
        );
    }

    #[test]
    fn omitted_cache_counts_are_not_measured_misses_or_changes_to_billing() {
        for read in [Value::Null, json!(0), json!(2)] {
            let n = read.as_i64();
            let gemini = json!({"promptTokenCount":8,"candidatesTokenCount":2,"cachedContentTokenCount":read});
            let chat = json!({"prompt_tokens":8,"completion_tokens":2,
                "prompt_tokens_details":{"cached_tokens":read}});
            let interactions =
                json!({"total_input_tokens":8,"total_output_tokens":2,"total_cached_tokens":read});
            let messages = json!({"input_tokens":8-n.unwrap_or(0),"output_tokens":2,"cache_read_input_tokens":read});
            for usage in [
                gemini_usage(&gemini),
                HostedUsage::without_writes(chat_counts(&chat, false).unwrap()),
                HostedUsage::without_writes(interaction_counts(&interactions).unwrap()),
                messages_usage(&messages).unwrap(),
            ] {
                assert_eq!(usage.billable(), [Some(8), Some(n.unwrap_or(0)), Some(2)]);
                assert_eq!(usage.measured_cache(), n.map(|cached| (8, cached)));
            }
        }
    }

    #[test]
    fn kimi_chat_counts_require_consistent_cache_evidence_on_the_issuing_route() {
        for flat in [Value::Null, json!(0), json!(2)] {
            let mut usage = json!({"prompt_tokens":8,"completion_tokens":1,"cached_tokens":flat});
            assert_eq!(chat_counts(&usage, false).unwrap()[1], None);
            let n = flat.as_i64();
            let metered = HostedUsage::without_writes(chat_counts(&usage, true).unwrap());
            assert_eq!(metered.measured_cache(), n.map(|cached| (8, cached)));
            usage["prompt_tokens_details"] = json!({"cached_tokens":flat});
            assert_eq!(chat_counts(&usage, true).unwrap()[1], n);
        }
        let mut usage = json!({"prompt_tokens":8,"completion_tokens":1});
        for bad in [json!(-1), json!(9), json!("2")] {
            usage["cached_tokens"] = bad;
            assert!(chat_counts(&usage, true).is_none());
        }
        usage["cached_tokens"] = 2.into();
        usage["prompt_tokens_details"] = json!({"cached_tokens":0});
        assert!(chat_counts(&usage, true).is_none());
        assert_eq!(chat_counts(&usage, false).unwrap()[1], Some(0));
    }

    #[test]
    fn gemini_meter_checks_signed_range_before_settlement() {
        assert_eq!(
            gemini_usage(&json!({"thoughtsTokenCount":i64::MAX})).billable(),
            [None, None, Some(i64::MAX)]
        );
        for usage in [
            json!({"candidatesTokenCount":i64::MAX,"thoughtsTokenCount":1}),
            json!({"candidatesTokenCount":u64::MAX}),
            json!({"candidatesTokenCount":2,"thoughtsTokenCount":"1"}),
        ] {
            assert_eq!(gemini_counts(&usage), None, "{usage}");
        }
    }

    #[test]
    fn messages_delta_replaces_cumulative_usage_without_discarding_input() {
        let mut usage = MessagesUsage::default();
        assert_eq!(
            usage
                .observe(
                    &json!({"input_tokens":1,"cache_read_input_tokens":4,"output_tokens":1,
            "cache_creation_input_tokens":8})
                )
                .unwrap()
                .billable(),
            [None, None, Some(1)]
        );
        let final_usage = usage.observe(&json!({"output_tokens":3})).unwrap();
        assert_eq!(final_usage.billable(), [None, None, Some(3)]);
        assert_eq!(final_usage.measured_cache(), Some((13, 4)));
        let evidence = final_usage.cache_write_evidence().unwrap();
        assert_eq!(evidence["input_tokens"], "13");
        assert_eq!(evidence["write_tokens"], "8");
        assert_eq!(evidence["cached_tokens"], "4");
    }

    #[test]
    fn gemini_media_is_neither_delivered_nor_priced_as_text() {
        let reply = |parts| json!({"candidates":[{"content":{"parts":parts}}]});
        assert!(
            gemini_shape(&reply(json!([{"text":"ok","thoughtSignature":"fixture"}]))).is_some()
        );
        assert!(
            gemini_shape(&reply(
                json!([{"text":"ok"},{"inlineData":{"mimeType":"image/png","data":"AA=="}}])
            ))
            .is_none()
        );
        let usage = |modality| {
            json!({"promptTokenCount":8,"candidatesTokenCount":2,
            "candidatesTokensDetails":[{"modality":modality,"tokenCount":2}]})
        };
        assert_eq!(
            gemini_usage(&usage("TEXT")).billable(),
            [Some(8), Some(0), Some(2)]
        );
        assert_eq!(gemini_usage(&usage("IMAGE")).billable(), UNKNOWN);
    }
}
