use super::{
    HOSTED_TEXT_BODY_BYTES, HostedRequestError, HostedTextRequest, Responses, ResponsesInput,
    check_normalized, each, only,
};
use crate::WireApi;
use serde_json::{Value, json};

/// One complete, portable text prefix. The socket owns its lifetime and route.
pub struct HostedResponsesHistory {
    model: String,
    input: Box<[u8]>,
    cache_options: Option<Value>,
    cache_key: Option<String>,
}

impl HostedResponsesHistory {
    pub fn checkpoint(request: &HostedTextRequest, response: &Value) -> Option<Self> {
        if request.wire != WireApi::Responses
            || !request.http_features().is_empty()
            || response["model"].as_str() != Some(request.model.as_str())
            || response["status"] != "completed"
            // Do not emulate a stateful turn if hidden reasoning may be missing.
            || response.pointer("/usage/output_tokens_details/reasoning_tokens")?.as_u64()? != 0
        {
            return None;
        }
        let output = &response["output"];
        each(output, |item| {
            (item["status"] == "completed").then_some(())?;
            output_message(item)
        })?;
        crate::json_size::serialized_len(output, HOSTED_TEXT_BODY_BYTES)?;
        let request: Responses = serde_json::from_slice(request.body()).ok()?;
        let mut input = items(request.input);
        input.extend(output.as_array()?.iter().cloned());
        let input = serde_json::to_vec(&input).ok()?;
        check_normalized(&input).ok()?;
        Some(Self {
            model: request.model,
            input: input.into_boxed_slice(),
            cache_options: request.prompt_cache_options,
            cache_key: request.prompt_cache_key,
        })
    }

    pub fn input_len(&self) -> usize {
        self.input.len()
    }

    pub fn append(
        &self,
        request: HostedTextRequest,
    ) -> Result<HostedTextRequest, HostedRequestError> {
        use HostedRequestError::Invalid;
        if request.wire != WireApi::Responses
            || !request.http_features().is_empty()
            || request.model != self.model
        {
            return Err(Invalid);
        }
        let mut request: Responses = serde_json::from_slice(request.body()).map_err(|_| Invalid)?;
        // A retained breakpoint without its own TTL inherits the request
        // default. Replaying it under changed options can change prior costs.
        if request.prompt_cache_options != self.cache_options
            || request.prompt_cache_key != self.cache_key
        {
            return Err(Invalid);
        }
        let mut input: Vec<Value> = serde_json::from_slice(&self.input).map_err(|_| Invalid)?;
        input.extend(items(request.input));
        // Top-level instructions belong to the new request. Developer messages
        // already in the previous input remain in place.
        request.input = ResponsesInput::History(input);
        HostedTextRequest::responses(serde_json::to_value(request).map_err(|_| Invalid)?)
    }
}

fn items(input: ResponsesInput) -> Vec<Value> {
    match input {
        ResponsesInput::Text(text) => vec![json!({"role":"user","content":text})],
        ResponsesInput::History(items) => items,
    }
}

pub(super) fn output_message(item: &Value) -> Option<()> {
    only(item, &["type", "id", "role", "status", "content", "phase"])?;
    (item["type"] == "message"
        && item["role"] == "assistant"
        && matches!(item["status"].as_str(), Some("completed" | "incomplete"))
        && crate::is_ascii_token(item["id"].as_str()?, 256)
        && matches!(
            item["phase"].as_str(),
            None | Some("commentary" | "final_answer")
        )
        && (item["phase"].is_null() || item["phase"].is_string()))
    .then_some(())?;
    each(&item["content"], |part| match part["type"].as_str()? {
        "output_text" => {
            only(part, &["type", "text", "annotations", "logprobs"])?;
            (part["text"].is_string()
                && part["annotations"].as_array().is_some_and(Vec::is_empty)
                && (part["logprobs"].is_null()
                    || part["logprobs"].as_array().is_some_and(Vec::is_empty)))
            .then_some(())
        }
        "refusal" => {
            only(part, &["type", "refusal"])?;
            part["refusal"].is_string().then_some(())
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(body: Value) -> HostedTextRequest {
        HostedTextRequest::responses(body).unwrap()
    }

    fn output() -> Value {
        json!({"type":"message","id":"msg_fixture","role":"assistant","phase":"final_answer",
            "status":"completed","content":[{"type":"output_text","text":"Ready ✓","annotations":[]}]})
    }

    #[test]
    fn rejects_malformed_refusal_parts() {
        let mut message = output();
        for part in [
            json!({"type":"refusal"}),
            json!({"type":"refusal","refusal":null}),
            json!({"type":"refusal","refusal":42}),
            json!({"type":"refusal","refusal":"No.","text":"Not an output_text part."}),
        ] {
            message["content"] = json!([part]);
            assert!(output_message(&message).is_none(), "{message}");
        }
    }

    #[test]
    fn expands_text_without_rewriting_output_or_inheriting_instructions() {
        let first = request(json!({
            "model":"fixture","input":[{"role":"developer","content":"Keep this."},
                {"role":"user","content":"Hello."}],
            "instructions":"Only on the first turn.","max_output_tokens":16,"stream":true
        }));
        let mut message = output();
        message["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"refusal","refusal":"I cannot answer that."}));
        let response = json!({"model":"fixture","status":"completed","output":[message],
            "usage":{"output_tokens_details":{"reasoning_tokens":0}}});
        let history = HostedResponsesHistory::checkpoint(&first, &response).unwrap();
        let next = history
            .append(request(json!({
                "model":"fixture","input":"Continue.","max_output_tokens":16,"stream":true,
                "instructions":"Just for this turn."
            })))
            .unwrap();
        let body: Value = serde_json::from_slice(next.body()).unwrap();
        assert_eq!(
            body["input"],
            json!([
                {"role":"developer","content":"Keep this."},
                {"role":"user","content":"Hello."},
                message,
                {"role":"user","content":"Continue."}
            ])
        );
        assert_eq!(body["instructions"], "Just for this turn.");
        assert_eq!(body["store"], false);
        assert_eq!(next.input_bytes, next.body().len());
    }

    #[test]
    fn declines_lossy_or_oversized_checkpoints() {
        let first = request(json!({"model":"fixture","input":"Hi","max_output_tokens":16}));
        let mut response = json!({"model":"fixture","status":"completed","output":[output()]});
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
        response["usage"] = json!({"output_tokens_details":{"reasoning_tokens":1}});
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
        response["usage"]["output_tokens_details"]["reasoning_tokens"] = json!(0);
        response["output"][0]["content"][0]["text"] = json!("z".repeat(HOSTED_TEXT_BODY_BYTES));
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
        response["output"] = json!([output(), {"type":"reasoning","id":"rs_fixture","summary":[]}]);
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
    }

    #[test]
    fn incomplete_items_are_explicit_history_only() {
        let first = request(json!({"model":"fixture","input":"Hi","max_output_tokens":16}));
        let mut item = output();
        item["status"] = json!("incomplete");
        let continued = request(json!({
            "model":"fixture","max_output_tokens":16,
            "input":[{"role":"user","content":"Hi"},item,{"role":"user","content":"Continue."}]
        }));
        let body: Value = serde_json::from_slice(continued.body()).unwrap();
        assert_eq!(body["input"][1], item);
        let mut response = json!({"model":"fixture","status":"incomplete","output":[item],
            "usage":{"output_tokens_details":{"reasoning_tokens":0}}});
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
        response["status"] = json!("completed");
        assert!(HostedResponsesHistory::checkpoint(&first, &response).is_none());
        item["status"] = json!("in_progress");
        assert!(output_message(&item).is_none());
    }

    #[test]
    fn continues_only_in_the_same_cache_namespace() {
        let first = request(json!({
            "model":"fixture","input":"Hi","max_output_tokens":16,"prompt_cache_key":"stable"
        }));
        let response = json!({"model":"fixture","status":"completed","output":[output()],
            "usage":{"output_tokens_details":{"reasoning_tokens":0}}});
        let history = HostedResponsesHistory::checkpoint(&first, &response).unwrap();
        let followup = |key: &str| {
            request(json!({
                "model":"fixture","input":"Continue.","max_output_tokens":16,"prompt_cache_key":key
            }))
        };
        assert!(history.append(followup("stable")).is_ok());
        assert_eq!(
            history.append(followup("different")).err(),
            Some(HostedRequestError::Invalid)
        );
    }

    #[test]
    fn expanded_history_has_the_same_request_limit() {
        let large_turn = || {
            request(json!({
                "model":"fixture","input":"x".repeat(HOSTED_TEXT_BODY_BYTES / 2),
                "max_output_tokens":16,"stream":true
            }))
        };
        let response = json!({"model":"fixture","status":"completed","output":[output()],
            "usage":{"output_tokens_details":{"reasoning_tokens":0}}});
        let history = HostedResponsesHistory::checkpoint(&large_turn(), &response).unwrap();
        assert_eq!(
            history.append(large_turn()).err(),
            Some(HostedRequestError::TooLarge)
        );
    }
}
