//! Gemini Interactions model requests and lifecycle (steps and legacy content).
use super::completion::ResponseCompletion;
use serde_json::Value;

pub(crate) fn error_status(code: &str) -> Option<u16> {
    Some(match code {
        "invalid_request" | "failed_precondition" | "parameter_unknown" => 400,
        "authentication" => 401,
        "payment_required" => 402,
        "permission_denied" => 403,
        "not_found" | "model_not_found" => 404,
        "already_exists" | "aborted" => 409,
        "out_of_range" => 416,
        "rate_limit_exceeded" | "quota_exceeded" | "too_many_requests" => 429,
        "cancelled" => 499,
        "api_error" => 500,
        "unimplemented" => 501,
        "bad_gateway" => 502,
        "service_unavailable" => 503,
        "deadline_exceeded" | "gateway_timeout" => 504,
        _ => return None,
    })
}

pub(crate) fn supports_thinking_level(level: &str) -> bool {
    matches!(level, "minimal" | "low" | "medium" | "high" | "xhigh")
}

pub(crate) fn reference(local_key: &str, id: &str) -> Result<String, ()> {
    crate::json_fingerprint::sha256(&("gemini-interactions", local_key, id))
        .map(|digest| format!("interactions:{}", hex::encode(digest)))
        .map_err(|_| ())
}

pub(crate) fn resume_reference(local_key: &str, request: &Value) -> Result<Option<String>, ()> {
    let token = opaque_field(request, "continuation_token", 64 * 1024)?;
    token
        .map(|token| {
            crate::json_fingerprint::sha256(&("gemini-interactions-resume", local_key, token))
                .map(|digest| format!("interactions-resume:{}", hex::encode(digest)))
                .map_err(|_| ())
        })
        .transpose()
}

pub(crate) fn resumable_checkpoint_id(event: &Value) -> Option<&str> {
    if event["event_type"] != "interaction.status_update"
        || !matches!(
            event["status"].as_str(),
            Some("in_progress" | "requires_continuation" | "incomplete")
        )
    {
        return None;
    }
    opaque_field(event, "continuation_token", 64 * 1024).ok()??;
    opaque_field(event, "interaction_id", 4096).ok()?
}

pub(crate) fn validate_request(request: &Value) -> Result<(), &'static str> {
    let fields = request
        .as_object()
        .ok_or("interactions request must be an object")?;
    if fields.contains_key("agent") || fields.get("background") == Some(&Value::Bool(true)) {
        return Err("background and agent interactions are not supported");
    }
    if fields
        .get("background")
        .is_some_and(|value| !value.is_null() && !value.is_boolean())
    {
        return Err("background must be a boolean");
    }
    if fields
        .get("model")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("interactions require a model");
    }
    if fields.get("input").is_some_and(|value| {
        !value.is_null() && !value.is_string() && !value.is_array() && !value.is_object()
    }) {
        return Err("interactions input must be text, content, or an array");
    }
    opaque_field(request, "continuation_token", 64 * 1024)
        .map_err(|_| "continuation_token must be a nonempty opaque token")?;
    previous_id(request).map(|_| ())
}

pub(crate) fn previous_id(request: &Value) -> Result<Option<&str>, &'static str> {
    opaque_field(request, "previous_interaction_id", 4096)
        .map_err(|_| "previous_interaction_id must be a nonempty opaque identifier")
}

fn opaque_field<'a>(
    value: &'a Value,
    field: &str,
    max_bytes: usize,
) -> Result<Option<&'a str>, ()> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id))
            if !id.is_empty()
                && id.len() <= max_bytes
                && !id.chars().any(char::is_control)
                && id.trim() == id =>
        {
            Ok(Some(id))
        }
        _ => Err(()),
    }
}

pub(crate) fn resource(response: &Value) -> &Value {
    response.get("interaction").unwrap_or(response)
}

pub(crate) fn output(resource: &Value) -> Option<&Value> {
    resource
        .get("steps")
        .filter(|steps| !steps.is_null())
        .or_else(|| resource.get("outputs").filter(|outputs| !outputs.is_null()))
}

pub(crate) fn completion(response: &Value) -> ResponseCompletion {
    let interaction = resource(response);
    if !interaction.is_object()
        || interaction
            .get("error")
            .is_some_and(|error| !error.is_null())
        || interaction.get("errors").is_some_and(|errors| {
            !errors.is_null() && !errors.as_array().is_some_and(Vec::is_empty)
        })
    {
        return ResponseCompletion::Invalid;
    }
    let streamed = matches!(
        response.get("event_type").and_then(Value::as_str),
        Some("interaction.completed" | "interaction.complete" | "interaction.status_update")
    );
    match interaction.get("status").and_then(Value::as_str) {
        Some("requires_action")
            if output(interaction).is_some_and(|outputs| !valid_tool_outputs(outputs)) =>
        {
            ResponseCompletion::Invalid
        }
        Some("completed" | "requires_action")
            if streamed || output(interaction).is_some_and(Value::is_array) =>
        {
            ResponseCompletion::Completed
        }
        Some("cancelled" | "incomplete") => ResponseCompletion::Incomplete,
        Some("requires_continuation")
            if streamed
                || opaque_field(interaction, "continuation_token", 64 * 1024)
                    .is_ok_and(|token| token.is_some()) =>
        {
            ResponseCompletion::Incomplete
        }
        _ => ResponseCompletion::Invalid,
    }
}

fn valid_tool_outputs(outputs: &Value) -> bool {
    outputs
        .as_array()
        .is_some_and(|items| items.iter().any(valid_function_call))
}

fn valid_function_call(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("function_call")
        && ["id", "name"].iter().all(|field| {
            item.get(*field)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        })
}

#[derive(Default)]
pub(crate) struct InteractionsStreamCompletion {
    saw_function_call: bool,
}

impl InteractionsStreamCompletion {
    pub(crate) fn observe(&mut self, event: &Value) -> Option<ResponseCompletion> {
        match event.get("event_type").and_then(Value::as_str) {
            Some("step.start") => self.saw_function_call |= valid_function_call(&event["step"]),
            Some("content.start") => {
                self.saw_function_call |= valid_function_call(&event["content"]);
            }
            Some("content.delta") => {
                self.saw_function_call |= valid_function_call(&event["delta"]);
            }
            _ => {}
        }
        terminal_event(event).map(|completion| {
            if completion == ResponseCompletion::Completed
                && resource(event).get("status").and_then(Value::as_str) == Some("requires_action")
                && !self.saw_function_call
                && !output(resource(event)).is_some_and(valid_tool_outputs)
            {
                ResponseCompletion::Invalid
            } else {
                completion
            }
        })
    }
}

pub(crate) fn terminal_event(event: &Value) -> Option<ResponseCompletion> {
    match event.get("event_type").and_then(Value::as_str) {
        Some("interaction.completed" | "interaction.complete") => Some(completion(event)),
        Some("error") => Some(ResponseCompletion::Invalid),
        Some("interaction.status_update") => {
            match resource(event).get("status").and_then(Value::as_str) {
                Some("failed") => Some(ResponseCompletion::Invalid),
                Some("cancelled") => Some(ResponseCompletion::Incomplete),
                // The legacy event had an interaction resource. Modern requires_action
                // is followed by the terminal event with final usage.
                Some("requires_action") if event.get("interaction").is_some() => {
                    Some(completion(event))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_requests_retain_tools_signatures_and_opaque_predecessors() {
        let body = json!({"model":"synthetic-model","previous_interaction_id":"opaque-id","input":[{"type":"function_result","call_id":"call-one","result":"ok"}],"tools":[{"type":"function","name":"lookup"}],"store":false});
        let before = body.clone();
        assert!(validate_request(&body).is_ok());
        assert_eq!(previous_id(&body), Ok(Some("opaque-id")));
        assert_eq!(body, before);
        for invalid in [
            json!({"model":"test","background":true}),
            json!({"agent":"test"}),
            json!({"model":"test","previous_interaction_id":[]}),
            json!({"model":"test","continuation_token":" \t"}),
            json!({"model":"test","input":123}),
        ] {
            assert!(validate_request(&invalid).is_err());
        }
    }

    #[test]
    fn long_decode_checkpoints_are_incomplete_not_success() {
        let mut partial = json!({"id":"i","status":"requires_continuation","steps":[]});
        assert_eq!(completion(&partial), ResponseCompletion::Invalid);
        partial["continuation_token"] = "opaque-token".into();
        assert_eq!(completion(&partial), ResponseCompletion::Incomplete);
        let checkpoint = json!({"event_type":"interaction.status_update","interaction_id":"i",
            "status":"requires_continuation","continuation_token":"opaque-token"});
        assert_eq!(terminal_event(&checkpoint), None);
        let terminal = json!({"event_type":"interaction.completed","interaction":
            {"id":"i","status":"requires_continuation","usage":{"total_input_tokens":3}}});
        assert_eq!(
            terminal_event(&terminal),
            Some(ResponseCompletion::Incomplete)
        );
    }

    #[test]
    fn lifecycle_events_do_not_fabricate_success_or_require_terminal_outputs() {
        assert_eq!(
            terminal_event(
                &json!({"event_type":"interaction.created","interaction":{"id":"i","status":"in_progress"}})
            ),
            None
        );
        assert_eq!(
            terminal_event(
                &json!({"event_type":"interaction.completed","interaction":{"id":"i","status":"completed","usage":{"total_input_tokens":3}}})
            ),
            Some(ResponseCompletion::Completed)
        );
        assert_eq!(
            completion(&json!({"status":"in_progress","outputs":[]})),
            ResponseCompletion::Invalid
        );
        assert_eq!(
            completion(&json!({"status":"completed","outputs":[],"errors":[{"code":"synthetic"}]})),
            ResponseCompletion::Invalid
        );
        assert_eq!(
            completion(
                &json!({"status":"requires_action","outputs":[{"type":"function_call","id":"c","name":"lookup"}]})
            ),
            ResponseCompletion::Completed
        );
    }
}
