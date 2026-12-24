use super::{AdapterError, AdapterResult, Block, required_text, validate_direct_tool_execution};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum ResponsesCallKind {
    Function,
    Custom,
}

impl ResponsesCallKind {
    pub(super) fn from_item(item: &Value) -> Option<Self> {
        match item.get("type")?.as_str()? {
            "function_call" => Some(Self::Function),
            "custom_tool_call" => Some(Self::Custom),
            _ => None,
        }
    }

    pub(super) const fn item_type(self) -> &'static str {
        match self {
            Self::Function => "function_call",
            Self::Custom => "custom_tool_call",
        }
    }

    pub(super) const fn input_field(self) -> &'static str {
        match self {
            Self::Function => "arguments",
            Self::Custom => "input",
        }
    }

    pub(super) fn read_input(
        self,
        value: &Value,
        invalid: impl FnOnce() -> AdapterError,
    ) -> AdapterResult<&str> {
        value
            .get(self.input_field())
            .and_then(Value::as_str)
            .ok_or_else(invalid)
    }

    pub(super) fn portable_arguments(self, input: &str) -> String {
        match self {
            Self::Function => input.to_owned(),
            Self::Custom => json!({"input": input}).to_string(),
        }
    }
}

pub(super) struct ResponsesCall<'a> {
    kind: ResponsesCallKind,
    id: &'a str,
    name: &'a str,
    input: &'a str,
}

impl<'a> ResponsesCall<'a> {
    pub(super) fn parse(
        item: &'a Value,
        invalid: fn() -> AdapterError,
    ) -> AdapterResult<Option<Self>> {
        let Some(kind) = ResponsesCallKind::from_item(item) else {
            return Ok(None);
        };
        validate_execution(item)?;
        Ok(Some(Self {
            kind,
            // The output item ID identifies stream events, not the tool result.
            id: required_text(item, "call_id").map_err(|_| invalid())?,
            name: required_text(item, "name").map_err(|_| invalid())?,
            input: kind.read_input(item, invalid)?,
        }))
    }

    pub(super) fn completed_block(self) -> Block {
        self.block(self.kind.portable_arguments(self.input))
    }

    pub(super) fn started_block(self) -> Block {
        // A raw custom input cannot be emitted as partial JSON arguments.
        self.block(match self.kind {
            ResponsesCallKind::Function => self.input.to_owned(),
            ResponsesCallKind::Custom => String::new(),
        })
    }

    fn block(&self, arguments: String) -> Block {
        Block::ToolCall {
            id: self.id.to_owned(),
            name: self.name.to_owned(),
            arguments,
        }
    }
}

pub(super) fn validate_execution(call: &Value) -> AdapterResult<()> {
    validate_direct_tool_execution(
        call,
        AdapterError::upstream_response_invalid().with_parameter("tool_calls.async"),
        AdapterError::upstream_response_invalid().with_parameter("tool_calls.caller"),
    )?;
    // Converted requests declare flat tools. A returned namespace would
    // address a different tool, not the flattened declaration.
    if call.get("namespace").is_some_and(|value| !value.is_null()) {
        return Err(
            AdapterError::upstream_response_invalid().with_parameter("tool_calls.namespace")
        );
    }
    Ok(())
}
