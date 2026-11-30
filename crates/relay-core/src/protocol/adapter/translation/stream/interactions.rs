use super::super::interactions as codec;
use super::*;
use crate::protocol::interactions as wire;

#[derive(Debug, Default)]
pub(super) struct InteractionSteps {
    id: Option<String>,
    steps: BTreeMap<u64, Step>,
}

#[derive(Debug)]
struct Step {
    kind: StepKind,
    native: usize,
    first_block: usize,
    last_block: Option<usize>,
    open: bool,
    inline_arguments: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKind {
    Output,
    LegacyText,
    Thought,
    Call,
    LegacyCall,
}

impl StepKind {
    fn is_call(self) -> bool {
        matches!(self, Self::Call | Self::LegacyCall)
    }
}

fn invalid() -> AdapterError {
    AdapterError::upstream_stream_invalid().with_parameter("interaction.steps")
}

impl TranslationStream {
    pub(super) fn interactions(&mut self, event: &Value) -> AdapterResult<bool> {
        let resource = wire::resource(event);
        match event["event_type"].as_str() {
            Some("interaction.created" | "interaction.start") => {
                if self.interaction_steps.id.is_some()
                    || resource["status"].as_str().is_none_or(|status| {
                        !matches!(status, "in_progress" | "queued" | "created")
                    })
                {
                    return Err(invalid());
                }
                self.interaction_steps.id = Some(
                    required_text(resource, "id")
                        .map_err(|_| invalid())?
                        .to_owned(),
                );
            }
            Some("interaction.status_update") => {
                if let Some(id) = event["interaction_id"]
                    .as_str()
                    .or_else(|| resource["id"].as_str())
                    && Some(id) != self.interaction_steps.id.as_deref()
                {
                    return Err(invalid());
                }
                if matches!(resource["status"].as_str(), Some("failed" | "cancelled")) {
                    self.upstream_error = Some(event.clone());
                    return Err(AdapterError::upstream_stream_invalid()
                        .with_parameter("interaction.status"));
                }
                if event.get("interaction").is_some() && resource["status"] == "requires_action" {
                    // Older compatible endpoints terminated with this resource.
                    return self.finish_interaction(event);
                }
            }
            Some("step.start" | "content.start") => {
                self.begin_interaction_step(event)?;
            }
            Some("step.delta" | "content.delta") => self.interaction_delta(event)?,
            Some("step.stop" | "content.stop") => self.end_interaction_step(event)?,
            Some("interaction.completed" | "interaction.complete") => {
                return self.finish_interaction(event);
            }
            _ => {
                return Err(AdapterError::upstream_stream_invalid()
                    .with_parameter("interaction.event_type"));
            }
        }
        Ok(false)
    }

    fn begin_interaction_step(&mut self, event: &Value) -> AdapterResult<()> {
        let index = event["index"].as_u64().ok_or_else(invalid)?;
        if self.interaction_steps.id.is_none()
            || self
                .interaction_steps
                .steps
                .last_key_value()
                .is_some_and(|(last, step)| *last >= index || (step.open && !step.kind.is_call()))
        {
            return Err(invalid());
        }
        let mut native = event
            .get("step")
            .or_else(|| event.get("content"))
            .cloned()
            .ok_or_else(invalid)?;
        let kind = match native["type"].as_str() {
            Some("model_output") if event["event_type"] == "step.start" => {
                if native["content"].is_null() {
                    native["content"] = json!([]);
                }
                StepKind::Output
            }
            Some("text") if event["event_type"] == "content.start" => {
                if native["text"].is_null() {
                    native["text"] = "".into();
                }
                StepKind::LegacyText
            }
            Some("thought") => StepKind::Thought,
            Some("function_call") => {
                if native["arguments"].is_null() {
                    native["arguments"] = json!({});
                }
                if event["event_type"] == "content.start" {
                    StepKind::LegacyCall
                } else {
                    StepKind::Call
                }
            }
            _ => return Err(invalid()),
        };
        let first_block = self.decoded_response.blocks.len();
        let mut blocks = if kind == StepKind::LegacyCall {
            vec![Block::ToolCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            }]
        } else {
            codec::output_step(&native).map_err(|_| invalid())?
        };
        let mut inline_arguments = false;
        if kind == StepKind::Call
            && let [
                Block::ToolCall {
                    id,
                    name,
                    arguments,
                },
            ] = blocks.as_mut_slice()
        {
            self.translation_request.validate_tool_call(id, name)?;
            inline_arguments = arguments != "{}";
            if !inline_arguments {
                arguments.clear();
            }
        }
        let last_block = blocks.len().checked_sub(1).map(|last| first_block + last);
        self.decoded_response.blocks.extend(blocks);
        self.interaction_steps.steps.insert(
            index,
            Step {
                kind,
                native: self.decoded_response.native_output.len(),
                first_block,
                last_block,
                open: true,
                inline_arguments,
            },
        );
        self.decoded_response.native_output.push(native);
        Ok(())
    }

    fn interaction_delta(&mut self, event: &Value) -> AdapterResult<()> {
        let index = event["index"].as_u64().ok_or_else(invalid)?;
        let step = self
            .interaction_steps
            .steps
            .get_mut(&index)
            .filter(|step| step.open)
            .ok_or_else(invalid)?;
        let delta = &event["delta"];
        match (step.kind, delta["type"].as_str()) {
            (StepKind::Output | StepKind::LegacyText, Some("text")) => {
                let text = codec::text(delta).map_err(|_| invalid())?;
                append_text(&mut self.decoded_response.blocks, step, text)?;
            }
            (StepKind::Thought, Some("thought_summary")) => {
                checked(delta, &["type", "content"]).map_err(|_| invalid())?;
                let part = &delta["content"];
                let text = codec::text(part).map_err(|_| invalid())?;
                let native = &mut self.decoded_response.native_output[step.native];
                if native["summary"].is_null() {
                    native["summary"] = json!([]);
                }
                native["summary"]
                    .as_array_mut()
                    .ok_or_else(invalid)?
                    .push(part.clone());
                step.last_block = Some(self.decoded_response.blocks.len());
                self.decoded_response
                    .blocks
                    .push(Block::Reasoning(text.into()));
            }
            (StepKind::Thought, Some("thought_signature")) => {
                checked(delta, &["type", "signature"]).map_err(|_| invalid())?;
                let signature = required_text(delta, "signature").map_err(|_| invalid())?;
                let native = &mut self.decoded_response.native_output[step.native];
                if native["signature"]
                    .as_str()
                    .is_some_and(|known| !known.is_empty() && known != signature)
                {
                    return Err(invalid());
                }
                native["signature"] = signature.into();
            }
            (StepKind::Call, Some("arguments_delta")) if !step.inline_arguments => {
                checked(delta, &["type", "arguments"]).map_err(|_| invalid())?;
                let Some(Block::ToolCall { arguments, .. }) = step
                    .last_block
                    .and_then(|index| self.decoded_response.blocks.get_mut(index))
                else {
                    return Err(invalid());
                };
                arguments.push_str(delta["arguments"].as_str().ok_or_else(invalid)?);
            }
            (StepKind::LegacyCall, Some("function_call")) => {
                let native = &mut self.decoded_response.native_output[step.native];
                merge_legacy_call(native, delta)?;
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn end_interaction_step(&mut self, event: &Value) -> AdapterResult<()> {
        let index = event["index"].as_u64().ok_or_else(invalid)?;
        let step = self
            .interaction_steps
            .steps
            .get_mut(&index)
            .filter(|step| step.open)
            .ok_or_else(invalid)?;
        let native = &mut self.decoded_response.native_output[step.native];
        if let Some(index) = step.last_block {
            if step.kind == StepKind::LegacyCall {
                let [block] = codec::output_step(native)
                    .map_err(|_| invalid())?
                    .try_into()
                    .map_err(|_| invalid())?;
                self.decoded_response.blocks[index] = block;
            }
            match &mut self.decoded_response.blocks[index] {
                Block::ToolCall { arguments, .. } => {
                    if arguments.is_empty() {
                        "{}".clone_into(arguments);
                    }
                    native["arguments"] =
                        codec::arguments_object(arguments).map_err(|_| invalid())?;
                }
                Block::Text(text) if step.kind == StepKind::LegacyText => {
                    native["text"] = text.as_str().into();
                }
                Block::Text(text) => {
                    let parts = native["content"].as_array_mut().ok_or_else(invalid)?;
                    let part = index - step.first_block;
                    if let Some(last) = parts.get_mut(part) {
                        last["text"] = text.as_str().into();
                    } else if part == parts.len() {
                        parts.push(json!({"type":"text","text":text}));
                    } else {
                        return Err(invalid());
                    }
                }
                Block::Reasoning(_) => {}
                _ => return Err(invalid()),
            }
            self.closed.extend(step.first_block..=index);
        }
        step.open = false;
        Ok(())
    }

    fn finish_interaction(&mut self, event: &Value) -> AdapterResult<bool> {
        let resource = wire::resource(event);
        let id = required_text(resource, "id").map_err(|_| invalid())?;
        if self
            .interaction_steps
            .id
            .as_deref()
            .is_some_and(|known| known != id)
            || self.interaction_steps.steps.values().any(|step| step.open)
            || wire::completion(event) == crate::protocol::completion::ResponseCompletion::Invalid
        {
            self.upstream_error = Some(event.clone());
            return Err(
                AdapterError::upstream_stream_invalid().with_parameter("interaction.status")
            );
        }
        if let Some(output) = wire::output(resource) {
            let steps = output.as_array().ok_or_else(invalid)?;
            if self.interaction_steps.steps.is_empty() {
                for step in steps {
                    self.decoded_response
                        .blocks
                        .extend(codec::output_step(step).map_err(|_| invalid())?);
                }
            } else if self.decoded_response.native_output.len() != steps.len()
                || self
                    .decoded_response
                    .native_output
                    .iter()
                    .zip(steps)
                    .any(|(seen, snapshot)| {
                        codec::output_step(snapshot).is_err()
                            || codec::comparable_step(seen) != codec::comparable_step(snapshot)
                    })
            {
                return Err(AdapterError::upstream_stream_invalid()
                    .with_parameter("interaction.steps.snapshot"));
            }
            self.decoded_response.native_output.clone_from(steps);
        } else if self.interaction_steps.id.is_none() {
            return Err(invalid());
        }
        self.finish_reason = Some(
            codec::output_finish(&resource["status"], &self.decoded_response.blocks).map_err(
                |_| AdapterError::upstream_stream_invalid().with_parameter("interaction.status"),
            )?,
        );
        self.decoded_response.native_output = self
            .decoded_response
            .native_output
            .iter()
            .map(codec::replay_step)
            .collect();
        Ok(true)
    }
}

fn append_text(blocks: &mut Vec<Block>, step: &mut Step, delta: &str) -> AdapterResult<()> {
    if let Some(last) = step.last_block {
        let Block::Text(text) = &mut blocks[last] else {
            return Err(invalid());
        };
        text.push_str(delta);
    } else {
        step.last_block = Some(blocks.len());
        blocks.push(Block::Text(delta.into()));
    }
    Ok(())
}

fn merge_legacy_call(call: &mut Value, delta: &Value) -> AdapterResult<()> {
    checked(delta, &["type", "id", "name", "arguments"]).map_err(|_| invalid())?;
    for field in ["id", "name", "arguments"] {
        let Some(value) = delta.get(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let missing = call[field].is_null() || (field == "arguments" && call[field] == json!({}));
        if !missing && call[field] != *value {
            return Err(invalid());
        }
        call[field] = value.clone();
    }
    Ok(())
}
