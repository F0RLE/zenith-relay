use super::{
    HostedStreamObservation::{None as NoObservation, Usage},
    HostedUsage, INVALID_RESPONSE, ResponseCompletion,
    native::{Observation, terminal, update},
};
use crate::gateway::hosted::ChatUsage;
use crate::gateway::hosted::interaction::Stored;
use crate::gateway::hosted::native::{
    chat_counts, chat_identity, chat_part, interaction_counts, interaction_identity,
    interaction_reply_shape, text_interaction_step,
};
use crate::protocol::{
    completion::ChatStreamCompletion,
    interactions,
    response_text::{interaction_step_has_text, interactions_has_text, nonblank_text},
};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Chat {
    identity: Option<(String, String)>,
    completion: ChatStreamCompletion,
    usage: HostedUsage,
    pub(super) text: bool,
    contract: ChatUsage,
    conversion: Option<(String, bool)>,
    saw_calls: bool,
}

impl Chat {
    pub(super) fn new(contract: ChatUsage, conversion: Option<(String, bool)>) -> Self {
        Self {
            contract,
            conversion,
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, value: &Value) -> Observation {
        let (id, model) = chat_identity(value, "chat.completion.chunk").ok_or(INVALID_RESPONSE)?;
        let tools = match &self.conversion {
            Some((expected, _)) if expected != model => return Err(INVALID_RESPONSE),
            Some((_, tools)) => *tools,
            None => false,
        };
        let (stored_id, stored_model) = self
            .identity
            .get_or_insert_with(|| (id.to_owned(), model.to_owned()));
        if stored_id != id || stored_model != model {
            return Err(INVALID_RESPONSE);
        }
        let choices = value["choices"].as_array().ok_or(INVALID_RESPONSE)?;
        if let [choice] = choices.as_slice() {
            let delta = &choice["delta"];
            self.saw_calls |= chat_part(delta, tools).ok_or(INVALID_RESPONSE)?;
            if choice["index"].as_u64() != Some(0)
                || (!delta["role"].is_null() && delta["role"] != "assistant")
                || choice["finish_reason"] == "function_call"
                || (!choice["finish_reason"].is_null()
                    && (choice["finish_reason"] == "tool_calls") != self.saw_calls)
                || !value["usage"].is_null()
            {
                return Err(INVALID_RESPONSE);
            }
            self.text |= nonblank_text(&delta["content"]);
        } else if !choices.is_empty() {
            return Err(INVALID_RESPONSE);
        }
        self.completion
            .observe(value)
            .map_err(|_| INVALID_RESPONSE)?;
        if choices.is_empty() {
            let counts =
                chat_counts(&value["usage"], self.contract.kimi).ok_or(INVALID_RESPONSE)?;
            self.usage = HostedUsage::without_writes(counts);
            return Ok(Usage(self.usage));
        }
        Ok(NoObservation)
    }

    pub(super) fn hide_usage_chunk(&self, chunk: &Value) -> bool {
        !self.contract.include_in_stream && chunk["choices"].as_array().is_some_and(Vec::is_empty)
    }

    pub(super) fn done(&self) -> Observation {
        terminal(self.completion.outcome(), self.usage, self.text)
    }
}

#[derive(Default)]
pub(super) struct Interactions {
    id: Option<String>,
    step: Option<(u64, Step, bool)>,
    conversion: Option<(String, bool)>,
    stored: Option<Box<Stored>>,
    pub(super) terminal: Option<Value>,
    usage: HostedUsage,
    pub(super) text: bool,
}

#[derive(Clone, Copy)]
enum Step {
    Text,
    Thought,
    Call,
}

impl Interactions {
    pub(super) fn with_storage(mut self, stored: Option<Box<Stored>>) -> Self {
        self.stored = stored;
        self
    }

    pub(super) fn new(conversion: Option<(String, bool)>) -> Self {
        Self {
            conversion,
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, kind: &str, value: &Value) -> Observation {
        let resource = interactions::resource(value);
        let tools = self.conversion.as_ref().is_some_and(|(_, tools)| *tools)
            || self.stored.as_ref().is_some_and(|s| s.tools());
        if let Some(stored) = &mut self.stored {
            stored.observe(kind, value).ok_or(INVALID_RESPONSE)?;
        }
        if let Some((model, _)) = &self.conversion
            && (resource.get("model").is_some_and(|m| m != model)
                || (matches!(kind, "interaction.created" | "interaction.start")
                    && resource["model"] != model.as_str()))
        {
            return Err(INVALID_RESPONSE);
        }
        let mut usage = &value["usage"];
        match kind {
            "interaction.created" | "interaction.start" => {
                if self.id.is_some()
                    || !matches!(
                        resource["status"].as_str(),
                        Some("in_progress" | "queued" | "created")
                    )
                {
                    return Err(INVALID_RESPONSE);
                }
                interaction_reply_shape(resource, false).ok_or(INVALID_RESPONSE)?;
                self.id = Some(
                    interaction_identity(value)
                        .ok_or(INVALID_RESPONSE)?
                        .to_owned(),
                );
                usage = &resource["usage"];
            }
            "step.start" | "content.start" => {
                let index = value["index"].as_u64().ok_or(INVALID_RESPONSE)?;
                if self.id.is_none()
                    || self
                        .step
                        .is_some_and(|(prior, _, open)| open || index <= prior)
                {
                    return Err(INVALID_RESPONSE);
                }
                let step = value
                    .get("step")
                    .or_else(|| value.get("content"))
                    .ok_or(INVALID_RESPONSE)?;
                let legacy_empty_text =
                    kind == "content.start" && step["type"] == "text" && step["text"].is_null();
                let mode = if tools && step["type"] == "function_call" {
                    Step::Call
                } else if text_interaction_step(step) || legacy_empty_text {
                    if step["type"] == "thought" {
                        Step::Thought
                    } else {
                        Step::Text
                    }
                } else {
                    return Err(INVALID_RESPONSE);
                };
                self.text |= interaction_step_has_text(step);
                self.step = Some((index, mode, true));
            }
            "step.delta" | "content.delta" => {
                let step = self.open_step(value)?;
                let delta = &value["delta"];
                match (step, delta["type"].as_str()) {
                    (Step::Text, Some("text")) if delta["text"].is_string() => {
                        self.text |= nonblank_text(&delta["text"]);
                    }
                    (Step::Thought, Some("thought_summary"))
                        if delta["content"]["type"] == "text"
                            && delta["content"]["text"].is_string() => {}
                    (Step::Thought, Some("thought_signature"))
                        if delta["signature"].is_string() => {}
                    (Step::Call, Some("arguments_delta")) if delta["arguments"].is_string() => {}
                    (Step::Call, Some("function_call")) if kind == "content.delta" => {}
                    _ => return Err(INVALID_RESPONSE),
                }
                if kind == "step.delta" {
                    usage = &value["metadata"]["total_usage"];
                }
            }
            "step.stop" | "content.stop" => {
                self.open_step(value)?;
                self.step.as_mut().unwrap().2 = false;
            }
            "interaction.status_update" => {
                let id = self.id.as_deref().ok_or(INVALID_RESPONSE)?;
                interaction_reply_shape(resource, tools).ok_or(INVALID_RESPONSE)?;
                if value.get("interaction").is_some() {
                    if interaction_identity(value) != Some(id) {
                        return Err(INVALID_RESPONSE);
                    }
                    usage = &resource["usage"];
                } else if !value["interaction_id"].is_null() && value["interaction_id"] != id {
                    return Err(INVALID_RESPONSE);
                }
            }
            "interaction.completed" | "interaction.complete" => {
                if self
                    .id
                    .as_deref()
                    .zip(interaction_identity(value))
                    .is_none_or(|(a, b)| a != b)
                {
                    return Err(INVALID_RESPONSE);
                }
                interaction_reply_shape(resource, tools).ok_or(INVALID_RESPONSE)?;
                self.text |= interactions_has_text(value);
                usage = &resource["usage"];
            }
            _ => return Err(INVALID_RESPONSE),
        }
        let observation = if usage.is_null() {
            NoObservation
        } else {
            let counts = interaction_counts(usage).ok_or(INVALID_RESPONSE)?;
            update(&mut self.usage, HostedUsage::without_writes(counts))?;
            Usage(self.usage)
        };
        if let Some(outcome) = interactions::terminal_event(value) {
            if (outcome == ResponseCompletion::Completed || self.stored.is_some())
                && self.step.is_some_and(|step| step.2)
            {
                return Err(INVALID_RESPONSE);
            }
            if let Some(stored) = self.stored.take() {
                self.terminal = Some(stored.finish(resource).ok_or(INVALID_RESPONSE)?);
            }
            return terminal(outcome, self.usage, self.text);
        }
        Ok(observation)
    }

    fn open_step(&self, value: &Value) -> Result<Step, super::HostedExecutionError> {
        self.step
            .filter(|(index, _, open)| *open && value["index"].as_u64() == Some(*index))
            .map(|(_, step, _)| step)
            .ok_or(INVALID_RESPONSE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn converted_interactions_pin_the_model_and_do_not_grant_native_tools() {
        let mut stream = Interactions::new(Some(("fixture".into(), true)));
        let start = json!({"interaction":{"id":"id","status":"in_progress","model":"fixture"}});
        let mut other = start.clone();
        other["interaction"]["model"] = json!("other");
        assert_eq!(
            stream.observe("interaction.created", &other),
            Err(INVALID_RESPONSE)
        );
        let call = json!({"index":0,"step":{"type":"function_call","name":"echo","id":"a"}});
        for mut text in [
            Interactions::default(),
            Interactions::new(Some(("fixture".into(), false))),
        ] {
            text.observe("interaction.created", &start).unwrap();
            assert_eq!(text.observe("step.start", &call), Err(INVALID_RESPONSE));
        }
        stream.observe("interaction.created", &start).unwrap();
        stream.observe("step.start", &call).unwrap();
        assert_eq!(
            stream.observe(
                "step.delta",
                &json!({"index":0,"delta":{"type":"text","text":"wrong kind"}})
            ),
            Err(INVALID_RESPONSE)
        );
        stream.observe("step.stop", &json!({"index":0})).unwrap();
        other["interaction"]["status"] = json!("completed");
        assert_eq!(
            stream.observe("interaction.completed", &other),
            Err(INVALID_RESPONSE)
        );
    }

    #[test]
    fn interactions_status_does_not_expose_tool_steps_or_complete_them() {
        let mut stream = Interactions::default();
        stream
            .observe(
                "interaction.created",
                &json!({"interaction":{"id":"fixture","status":"in_progress"}}),
            )
            .unwrap();
        for status in ["in_progress", "requires_action"] {
            let update = json!({"event_type":"interaction.status_update",
                "interaction":{"id":"fixture","status":status,"steps":[
                    {"type":"function_call","name":"fixture-tool","id":"fixture-call"}]}});
            assert_eq!(
                stream.observe("interaction.status_update", &update),
                Err(INVALID_RESPONSE)
            );
        }
    }
}
