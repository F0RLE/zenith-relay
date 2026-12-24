use crate::WireApi;
use serde_json::Value;
use url::Url;

pub(crate) mod cache_write;

/// Derive the tokenizer URL from an already selected native generation URL.
pub(crate) fn native_input_token_count_url(wire: WireApi, mut generation: Url) -> Option<Url> {
    let (from, to) = match wire {
        WireApi::Responses => ("/responses", "/responses/input_tokens"),
        WireApi::Messages => ("/messages", "/messages/count_tokens"),
        WireApi::Gemini => (":generateContent", ":countTokens"),
        WireApi::ChatCompletions | WireApi::GeminiInteractions => return None,
    };
    let prefix = generation.path().strip_suffix(from)?;
    generation.set_path(&format!("{prefix}{to}"));
    Some(generation)
}

/// Read a native count endpoint's result, not generation usage.
pub(crate) fn native_input_token_count(
    wire: WireApi,
    reply: &Value,
) -> Option<(&'static str, u64)> {
    let field = match wire {
        WireApi::Responses | WireApi::Messages => "input_tokens",
        WireApi::Gemini => "totalTokens",
        WireApi::ChatCompletions | WireApi::GeminiInteractions => return None,
    };
    Some((field, reply.get(field)?.as_u64()?))
}

/// Keep wire field presence intact for both telemetry and strict metering.
pub(crate) struct GeminiTokenFields<'a> {
    pub(crate) input: Option<&'a Value>,
    pub(crate) cached: Option<&'a Value>,
    pub(crate) candidates: Option<&'a Value>,
    pub(crate) thoughts: Option<&'a Value>,
    pub(crate) total: Option<&'a Value>,
}

impl<'a> GeminiTokenFields<'a> {
    pub(crate) fn read(metadata: &'a Value) -> Self {
        Self {
            input: metadata.get("promptTokenCount"),
            cached: metadata.get("cachedContentTokenCount"),
            candidates: metadata.get("candidatesTokenCount"),
            thoughts: metadata.get("thoughtsTokenCount"),
            total: metadata.get("totalTokenCount"),
        }
    }
}

pub(crate) fn messages_total_input(
    ordinary: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
) -> Option<u64> {
    ordinary?
        .checked_add(cache_read.unwrap_or_default())?
        .checked_add(cache_write.unwrap_or_default())
}

pub(crate) fn output_with_reasoning(output: Option<u64>, reasoning: Option<u64>) -> Option<u64> {
    output?.checked_add(reasoning.unwrap_or_default())
}

pub(crate) fn output_reasoning_tokens(usage: &Value) -> Option<u64> {
    let details = usage.get("output_tokens_details")?;
    // DeepSeek Messages calls this subset of output_tokens `thinking_tokens`.
    ["reasoning_tokens", "thinking_tokens"]
        .into_iter()
        .find_map(|key| details.get(key).and_then(Value::as_u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_input_token_count_url_rewrites_only_the_generation_suffix() {
        for (wire, generation, count) in [
            (WireApi::Responses, "responses", "responses/input_tokens"),
            (WireApi::Messages, "messages", "messages/count_tokens"),
            (
                WireApi::Gemini,
                "models/model-fixture:generateContent",
                "models/model-fixture:countTokens",
            ),
        ] {
            let prefix = "https://provider.example:8443/custom%20root/v1";
            let url = Url::parse(&format!("{prefix}/{generation}")).unwrap();
            let count_url = native_input_token_count_url(wire, url).unwrap();
            assert_eq!(count_url.as_str(), format!("{prefix}/{count}"));
        }
        for (wire, path) in [
            (WireApi::Responses, "/v1/models"),
            (WireApi::Messages, "/v1/responses"),
            (
                WireApi::Gemini,
                "/v1beta/models/fixture:streamGenerateContent",
            ),
            (WireApi::ChatCompletions, "/v1/chat/completions"),
            (WireApi::GeminiInteractions, "/v1/interactions"),
        ] {
            let url = Url::parse(&format!("https://provider.example{path}")).unwrap();
            assert!(native_input_token_count_url(wire, url).is_none());
        }
    }

    #[test]
    fn native_input_token_count_requires_the_protocols_nonnegative_integer() {
        for (wire, field, other_field) in [
            (WireApi::Responses, "input_tokens", "totalTokens"),
            (WireApi::Messages, "input_tokens", "totalTokens"),
            (WireApi::Gemini, "totalTokens", "totalTokenCount"),
        ] {
            for count in [0, 42, u64::MAX] {
                let reply = json!({(field): count});
                assert_eq!(native_input_token_count(wire, &reply), Some((field, count)));
            }
            assert_eq!(
                native_input_token_count(wire, &json!({(other_field): 4})),
                None
            );
            for invalid in [
                Value::Null,
                json!(false),
                json!(-1),
                json!(1.5),
                json!("42"),
            ] {
                assert_eq!(
                    native_input_token_count(wire, &json!({(field): invalid})),
                    None
                );
            }
        }
        for wire in [WireApi::ChatCompletions, WireApi::GeminiInteractions] {
            assert_eq!(
                native_input_token_count(wire, &json!({"input_tokens": 1, "totalTokens": 1})),
                None
            );
        }
    }
}
