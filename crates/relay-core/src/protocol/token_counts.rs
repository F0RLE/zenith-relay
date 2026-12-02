use serde_json::Value;

pub(crate) mod cache_write;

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
