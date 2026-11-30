use super::{
    ResponseCompletion,
    meter::{HostedUsage, counter, counter_value, messages_usage},
};
use crate::WireApi;
use crate::protocol::token_counts::{GeminiTokenFields, output_with_reasoning};
use serde_json::{Map, Value};

type Usage = [Option<i64>; 3];
const UNKNOWN: Usage = [None; 3];

pub(super) fn gemini_counts(metadata: &Value) -> Option<Usage> {
    let usage = metadata.as_object()?;
    let fields = GeminiTokenFields::read(metadata);
    let input = counter_value(fields.input)?;
    let cached = counter_value(fields.cached)?.unwrap_or(0);
    if input.is_some_and(|input| cached > input)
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
    Some([input, input.map(|_| cached), output])
}

pub(super) fn gemini_usage(usage: &Value) -> Usage {
    gemini_counts(usage).unwrap_or(UNKNOWN)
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
    if !value.is_object()
        || value.get("error").is_some_and(|v| !v.is_null())
        || value.get("response").is_some()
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

pub(super) fn validate_reply(wire: WireApi, value: &Value) -> Option<()> {
    match wire {
        WireApi::Messages if value.get("response").is_none() => message_identity(value),
        WireApi::Gemini => gemini_shape(value),
        _ => None,
    }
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
    let text = |v: &Value| v["text"].as_str().is_some_and(|s| !s.trim().is_empty());
    match wire {
        WireApi::Messages => value["content"].as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block["type"] == "text" && text(block))
        }),
        WireApi::Gemini => value
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["thought"] != true && text(part))
            }),
        WireApi::Responses => value["output"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["type"] == "message"
                    && item["role"] == "assistant"
                    && item["content"].as_array().is_some_and(|content| {
                        content
                            .iter()
                            .any(|part| part["type"] == "output_text" && text(part))
                    })
            })
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
            "candidatesTokenCount":2,"thoughtsTokenCount":4,"totalTokenCount":14})),
            [Some(8), Some(5), Some(6)]
        );
        assert_eq!(
            gemini_usage(
                &json!({"promptTokenCount":8,"cachedContentTokenCount":9,"totalTokenCount":8})
            ),
            UNKNOWN
        );
        assert_eq!(
            gemini_usage(
                &json!({"promptTokenCount":8,"thoughtsTokenCount":4,"totalTokenCount":15})
            ),
            UNKNOWN
        );
        assert_eq!(
            gemini_usage(&json!({"promptTokenCount":8,"totalTokenCount":8})),
            [Some(8), Some(0), Some(0)]
        );
        assert_eq!(
            gemini_usage(&json!({"promptTokenCount":8})),
            [Some(8), Some(0), None]
        );
    }

    #[test]
    fn gemini_meter_checks_signed_range_before_settlement() {
        assert_eq!(
            gemini_usage(&json!({"thoughtsTokenCount":i64::MAX})),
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
        assert_eq!(gemini_usage(&usage("TEXT")), [Some(8), Some(0), Some(2)]);
        assert_eq!(gemini_usage(&usage("IMAGE")), UNKNOWN);
    }
}
