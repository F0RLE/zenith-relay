//! Native completion with identical billable usage on every wire.
use super::WireApi;
use serde_json::{Value, json};

pub(super) fn success(wire: WireApi, model: &str) -> Value {
    match wire {
        WireApi::Responses => json!({
            "object":"response","id":"resp_test","model":model,"status":"completed",
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
            "usage":{"input_tokens":8,"input_tokens_details":{"cached_tokens":2},"output_tokens":1}
        }),
        WireApi::ChatCompletions => json!({
            "object":"chat.completion","id":"chatcmpl-test","model":model,
            "choices":[{"index":0,"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":8,"prompt_tokens_details":{"cached_tokens":2},"completion_tokens":1}
        }),
        WireApi::Messages => json!({
            "type":"message","id":"msg_test","model":model,"role":"assistant","stop_reason":"end_turn",
            "content":[{"type":"text","text":"OK"}],
            "usage":{"input_tokens":6,"cache_read_input_tokens":2,"cache_creation_input_tokens":0,"output_tokens":1}
        }),
        WireApi::Gemini => json!({
            "candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"OK"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":2,"candidatesTokenCount":1,"totalTokenCount":9}
        }),
        WireApi::GeminiInteractions => json!({
            "object":"interaction","id":"int_test","model":model,"status":"completed",
            "steps":[{"type":"model_output","content":[{"type":"text","text":"OK"}]}],
            "usage":{"total_input_tokens":8,"total_cached_tokens":2,"total_output_tokens":1,"total_tokens":9}
        }),
    }
}
