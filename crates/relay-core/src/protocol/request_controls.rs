use crate::WireApi;
use serde_json::Value;

pub(crate) const MESSAGES_MIN_BUDGET: u64 = 1_024;
pub(crate) const MESSAGES_REPLY_RESERVE: u64 = 1_024;

// Relay's budget bridge mapping, not a provider capability or token limit.
const REASONING_BUDGETS: &[(&str, u64)] = &[
    ("none", 0),
    ("minimal", 1_024),
    ("low", 4_096),
    ("medium", 8_192),
    ("high", 16_384),
    ("xhigh", 24_576),
    ("max", 32_000),
];

/// Read only the explicit level for this wire API. Callers decide how to
/// interpret it and whether to consider implicit levels or token budgets.
pub(crate) fn explicit_reasoning_effort(request: &Value, wire_api: WireApi) -> Option<&str> {
    let path = match wire_api {
        WireApi::Responses => "/reasoning/effort",
        WireApi::ChatCompletions => "/reasoning_effort",
        WireApi::Messages => "/output_config/effort",
        WireApi::Gemini => "/generationConfig/thinkingConfig/thinkingLevel",
        WireApi::GeminiInteractions => "/generation_config/thinking_level",
    };
    request.pointer(path).and_then(Value::as_str)
}

/// Translate a canonical effort; `ultra` uses the same budget as `max`.
pub(crate) fn bridge_budget_for_effort(effort: &str) -> Option<u64> {
    let effort = if effort == "ultra" { "max" } else { effort };
    REASONING_BUDGETS
        .iter()
        .find_map(|&(level, budget)| (level == effort).then_some(budget))
}

/// Recover the canonical effort only for an exact bridge budget.
pub(crate) fn bridge_effort_for_budget(budget: u64) -> Option<&'static str> {
    REASONING_BUDGETS
        .iter()
        .find_map(|&(level, tokens)| (tokens == budget).then_some(level))
}
