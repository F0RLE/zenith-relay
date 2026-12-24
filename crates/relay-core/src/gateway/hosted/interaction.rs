//! Native stored Interactions are provider state. They never use the
//! portable history codec or accept a client-supplied signature.
use super::HostedTextRequest;
use crate::{is_ascii_token, protocol::interactions};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) struct Stored {
    model: String,
    allowed: BTreeSet<String>,
    required: bool,
    calls: Vec<Value>,
    arguments: Option<String>,
    checkpoint: Option<String>,
}

impl Stored {
    pub fn new(text: &HostedTextRequest) -> Option<Self> {
        let body: Value = serde_json::from_slice(text.body()).ok()?;
        let choice = &body["generation_config"]["tool_choice"];
        let forced = choice["allowed_tools"]["tools"][0].as_str();
        let mut allowed = BTreeSet::new();
        for tool in body["tools"].as_array().into_iter().flatten() {
            let name = tool["name"].as_str()?;
            if choice != "none" && forced.is_none_or(|f| f == name) {
                allowed.insert(name.to_owned());
            }
        }
        Some(Self {
            model: text.model.clone(),
            allowed,
            required: choice == "any" || forced.is_some(),
            calls: Vec::new(),
            arguments: None,
            checkpoint: None,
        })
    }

    pub fn tools(&self) -> bool {
        !self.allowed.is_empty()
    }

    fn call<'a>(&self, step: &'a Value) -> Option<(&'a str, &'a str)> {
        let id = step["id"].as_str()?;
        let name = step["name"].as_str()?;
        (is_ascii_token(id, 256) && self.allowed.contains(name)).then_some((id, name))
    }

    // The stream parser checks IDs, indices, step order, frame and total size.
    // Retain only calls and a possible long-decode checkpoint until terminal.
    pub fn observe(&mut self, kind: &str, value: &Value) -> Option<()> {
        let resource = interactions::resource(value);
        if resource.get("model").is_some_and(|v| v != &self.model) {
            return None;
        }
        match kind {
            "interaction.created" | "interaction.start" => {
                (resource["model"] == self.model).then_some(())?;
            }
            "interaction.status_update" if !resource["continuation_token"].is_null() => {
                let token = resource["continuation_token"].as_str()?;
                if token.len() > 64 * 1024
                    || token.is_empty()
                    || token.trim() != token
                    || token.chars().any(char::is_control)
                {
                    return None;
                }
                self.checkpoint = Some(token.to_owned());
            }
            "step.start" | "content.start" => {
                let step = value.get("step").or_else(|| value.get("content"))?;
                if step["type"] == "function_call" {
                    let (id, _) = self.call(step)?;
                    if self.calls.len() >= 64 || self.calls.iter().any(|c| c["id"] == id) {
                        return None;
                    }
                    self.calls.push(step.clone());
                    self.arguments = Some(String::new());
                }
            }
            "step.delta" | "content.delta" if self.arguments.is_some() => {
                let delta = &value["delta"];
                if delta["type"] != "arguments_delta" {
                    return None;
                }
                self.arguments
                    .as_mut()?
                    .push_str(delta["arguments"].as_str()?);
            }
            "step.stop" | "content.stop" => {
                if let Some(args) = self.arguments.take() {
                    let field = &mut self.calls.last_mut()?["arguments"];
                    if !args.is_empty() {
                        if !field.is_null() && !field.as_object().is_some_and(|v| v.is_empty()) {
                            return None;
                        }
                        *field = crate::strict_json::parse(&args).ok()?;
                    }
                    field.as_object()?;
                }
            }
            _ => {}
        }
        Some(())
    }

    pub fn finish(self, resource: &Value) -> Option<Value> {
        let mut terminal = resource.clone();
        if terminal["model"].is_null() {
            // The creation frame already established the exact model and ID.
            terminal["model"] = Value::String(self.model.clone());
        }
        if !self.calls.is_empty() {
            if let Some(steps) = interactions::output(resource) {
                let mut calls = steps
                    .as_array()?
                    .iter()
                    .filter(|s| s["type"] == "function_call");
                for seen in &self.calls {
                    let call = calls.next()?;
                    if ["id", "name", "arguments"]
                        .iter()
                        .any(|&k| seen[k] != call[k])
                    {
                        return None;
                    }
                }
                if calls.next().is_some() {
                    return None;
                }
            } else {
                terminal["steps"] = Value::Array(self.calls.clone());
            }
        }
        if matches!(
            resource["status"].as_str(),
            Some("requires_continuation" | "incomplete")
        ) && let Some(checkpoint) = &self.checkpoint
        {
            if !resource["continuation_token"].is_null()
                && resource["continuation_token"] != *checkpoint
            {
                return None;
            }
            terminal["continuation_token"] = Value::String(checkpoint.clone());
        }
        self.check(&terminal)?;
        Some(terminal)
    }

    pub fn check(&self, resource: &Value) -> Option<()> {
        if resource["model"] != self.model {
            return None;
        }
        let mut ids = BTreeSet::new();
        for step in interactions::output(resource)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|s| s["type"] == "function_call")
        {
            let (id, _) = self.call(step)?;
            if !ids.insert(id) || ids.len() > 64 || !step["arguments"].is_object() {
                return None;
            }
        }
        match resource["status"].as_str()? {
            "requires_action" if ids.is_empty() => None,
            "completed" if self.required => None,
            "requires_action" => Some(()),
            _ => ids.is_empty().then_some(()),
        }
    }
}
