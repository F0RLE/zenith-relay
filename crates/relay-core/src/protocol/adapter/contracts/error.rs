use crate::error_codes;
use crate::usage::ContinuationMismatch;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ShapeDiagnostic {
    shape: &'static str,
    fields: usize,
    rejected_field: &'static str,
    rejected_shape: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct JsonParseDiagnostic {
    reason: &'static str,
    shape: &'static str,
    line: usize,
    column: usize,
    bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SchemaDiagnostic {
    phase: &'static str,
    keyword: &'static str,
    schema_depth: usize,
    instance_depth: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SnapshotDiagnostic {
    item_kind: &'static str,
    reason: &'static str,
    before: &'static str,
    after: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AdapterDiagnostic {
    Continuation(ContinuationMismatch),
    NativeReplayMiss(crate::usage::NativeReplayMiss),
    Reasoning(crate::usage::ReasoningRejection),
    Json(JsonParseDiagnostic),
    Shape(ShapeDiagnostic),
    Schema(SchemaDiagnostic),
    ToolIdentity(&'static str),
    Snapshot(SnapshotDiagnostic),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdapterError {
    code: &'static str,
    message: &'static str,
    parameter: Option<&'static str>,
    diagnostic: Option<AdapterDiagnostic>,
}

impl AdapterError {
    pub(crate) const fn message_thread_settings_changed() -> Self {
        Self {
            code: error_codes::THREAD_FINGERPRINT_MISMATCH,
            message: "keep anthropic-beta and cache_control unchanged when continuing a thread",
            parameter: Some("thread"),
            diagnostic: None,
        }
    }

    pub(crate) const fn message_thread_unavailable(continuing: bool) -> Self {
        use crate::protocol::message_threads::{NOT_FOUND, UNSUPPORTED};
        let (code, message) = if continuing {
            (
                NOT_FOUND,
                "message thread is unavailable; replay the full conversation",
            )
        } else {
            (
                UNSUPPORTED,
                "no eligible native Messages route supports message threads",
            )
        };
        Self {
            code,
            message,
            parameter: Some("thread"),
            diagnostic: None,
        }
    }

    pub(crate) const fn upstream_protocol_unavailable() -> Self {
        Self {
            code: error_codes::UPSTREAM_PROTOCOL_UNAVAILABLE,
            message: "no compatible route supports the application's selected upstream protocol",
            parameter: Some("upstream_protocol"),
            diagnostic: None,
        }
    }

    pub const fn code(self) -> &'static str {
        self.code
    }

    pub const fn message(self) -> &'static str {
        self.message
    }

    pub const fn parameter(self) -> Option<&'static str> {
        self.parameter
    }

    pub(crate) const fn with_parameter(mut self, parameter: &'static str) -> Self {
        self.parameter = Some(parameter);
        self
    }

    pub(crate) fn with_shape_diagnostic(
        mut self,
        value: &serde_json::Value,
        rejected: Option<(&'static str, &serde_json::Value)>,
    ) -> Self {
        let kind = |value: &serde_json::Value| match value {
            serde_json::Value::Null => "null",
            serde_json::Value::Bool(_) => "boolean",
            serde_json::Value::Number(_) => "number",
            serde_json::Value::String(_) => "string",
            serde_json::Value::Array(_) => "array",
            serde_json::Value::Object(_) => "object",
        };
        self.diagnostic = Some(AdapterDiagnostic::Shape(ShapeDiagnostic {
            shape: kind(value),
            fields: value.as_object().map_or(0, |object| object.len()),
            rejected_field: rejected.map_or("none", |(field, _)| field),
            rejected_shape: rejected.map_or("none", |(_, value)| kind(value)),
        }));
        self
    }

    pub(crate) const fn with_diagnostics_from(mut self, cause: Self) -> Self {
        self.diagnostic = cause.diagnostic;
        self
    }

    pub(crate) fn with_snapshot_diagnostic(
        mut self,
        item: &serde_json::Value,
        reason: &'static str,
        before: Option<&serde_json::Value>,
        after: Option<&serde_json::Value>,
    ) -> Self {
        let shape = |value: Option<&serde_json::Value>| match value {
            None => "missing",
            Some(serde_json::Value::Null) => "null",
            Some(serde_json::Value::Bool(_)) => "boolean",
            Some(serde_json::Value::Number(_)) => "number",
            Some(serde_json::Value::String(_)) => "string",
            Some(serde_json::Value::Array(_)) => "array",
            Some(serde_json::Value::Object(_)) => "object",
        };
        let item_kind = match item.get("type").and_then(serde_json::Value::as_str) {
            Some("message") => "message",
            Some("reasoning") => "reasoning",
            Some("function_call") => "function_call",
            Some("custom_tool_call") => "custom_tool_call",
            Some("web_search_call") => "web_search_call",
            Some("file_search_call") => "file_search_call",
            Some("computer_call") => "computer_call",
            Some("image_generation_call") => "image_generation_call",
            Some("code_interpreter_call") => "code_interpreter_call",
            Some("mcp_call") => "mcp_call",
            Some("mcp_list_tools") => "mcp_list_tools",
            Some("mcp_approval_request") => "mcp_approval_request",
            Some("tool_search_call") => "tool_search_call",
            Some("compaction") => "compaction",
            _ => "other",
        };
        self.diagnostic = Some(AdapterDiagnostic::Snapshot(SnapshotDiagnostic {
            item_kind,
            reason,
            before: shape(before),
            after: shape(after),
        }));
        self
    }

    pub(crate) const fn with_tool_identity_diagnostic(mut self, reason: &'static str) -> Self {
        self.diagnostic = Some(AdapterDiagnostic::ToolIdentity(reason));
        self
    }

    pub(crate) const fn with_schema_diagnostic(
        mut self,
        phase: &'static str,
        keyword: &'static str,
        schema_depth: usize,
        instance_depth: usize,
    ) -> Self {
        self.diagnostic = Some(AdapterDiagnostic::Schema(SchemaDiagnostic {
            phase,
            keyword,
            schema_depth,
            instance_depth,
        }));
        self
    }

    pub(crate) const fn with_json_diagnostic(
        mut self,
        reason: &'static str,
        shape: &'static str,
        line: usize,
        column: usize,
        bytes: usize,
    ) -> Self {
        self.diagnostic = Some(AdapterDiagnostic::Json(JsonParseDiagnostic {
            reason,
            shape,
            line,
            column,
            bytes,
        }));
        self
    }

    pub(crate) const fn parameter_unsupported_for(parameter: &'static str) -> Self {
        Self::parameter_unsupported().with_parameter(parameter)
    }

    pub(crate) fn siwc_parameter_unsupported_for(parameter: &'static str) -> Self {
        Self {
            message: "Sign in with ChatGPT (SIWC) does not support this request parameter; remove it in the client or use a compatible pool route",
            ..Self::parameter_unsupported_for(parameter)
        }
    }

    pub fn is_upstream_failure(self) -> bool {
        matches!(
            self.code,
            error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID
                | error_codes::ADAPTER_UPSTREAM_STREAM_INVALID
        )
    }

    pub(crate) fn is_route_incompatible(self) -> bool {
        matches!(
            self.code,
            error_codes::ADAPTER_TOOL_UNSUPPORTED
                | error_codes::ADAPTER_PARAMETER_UNSUPPORTED
                | error_codes::ADAPTER_BINDING_UNSUPPORTED
                | error_codes::ADAPTER_REASONING_UNSUPPORTED
                | error_codes::ADAPTER_COMPACTION_UNSUPPORTED
        )
    }

    pub(crate) const fn invalid_request() -> Self {
        Self {
            code: error_codes::ADAPTER_INVALID_REQUEST,
            message: "request cannot be represented by the selected source adapter",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn foreign_compaction_requires_full_replay() -> Self {
        Self {
            message: "Continuing past the incompatible encrypted checkpoint needs full input without previous_response_id.",
            parameter: Some("previous_response_id"),
            ..Self::continuation_missing()
        }
    }

    pub(in crate::protocol::adapter) const fn compaction_unsupported() -> Self {
        Self {
            code: error_codes::ADAPTER_COMPACTION_UNSUPPORTED,
            message: "Responses compaction history requires a native Responses route",
            parameter: Some("input"),
            diagnostic: None,
        }
    }

    pub(in crate::protocol::adapter) const fn foreign_compaction_unsupported() -> Self {
        Self {
            message: "This route cannot use the encrypted history from chat compaction. Return to the provider and account that compacted this chat.",
            ..Self::compaction_unsupported()
        }
    }

    pub(crate) const fn parameter_unsupported() -> Self {
        Self {
            code: error_codes::ADAPTER_PARAMETER_UNSUPPORTED,
            message: "a request parameter has no lossless mapping on this route; use a compatible native endpoint",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn continuation_missing() -> Self {
        Self {
            code: error_codes::ADAPTER_CONTINUATION_MISSING,
            message: "the adapter no longer has the prior response needed for this continuation",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn private_continuation_unavailable() -> Self {
        Self {
            code: error_codes::RESPONSE_CONTINUATION_UNAVAILABLE,
            message: "response continuation is unavailable; resume with its original owner and context or start a new conversation",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn replay_missing(reason: crate::usage::NativeReplayMiss) -> Self {
        Self {
            diagnostic: Some(AdapterDiagnostic::NativeReplayMiss(reason)),
            ..Self::continuation_missing()
        }
    }

    pub(crate) fn native_replay_miss(&self) -> Option<crate::usage::NativeReplayMiss> {
        match self.diagnostic {
            Some(AdapterDiagnostic::NativeReplayMiss(reason)) => Some(reason),
            _ => None,
        }
    }

    pub(crate) const fn agent_message_unavailable() -> Self {
        Self {
            message: "encrypted agent history could not be authenticated with this Relay profile and local key; use the original profile and key, or start a new chat if the old key was lost; rebuilding Relay cannot recover a lost key",
            parameter: Some("input.agent_message.encrypted_content"),
            ..Self::continuation_missing()
        }
    }

    pub(crate) const fn continuation_mismatch() -> Self {
        Self::mismatch(ContinuationMismatch::Other)
    }

    pub(crate) const fn mismatch(reason: ContinuationMismatch) -> Self {
        Self {
            code: error_codes::ADAPTER_CONTINUATION_MISMATCH,
            message: "the continuation belongs to a different model or source route",
            parameter: None,
            diagnostic: Some(AdapterDiagnostic::Continuation(reason)),
        }
    }

    // Local usage only. Display and client-facing error envelopes stay generic.
    pub(crate) fn mismatch_reason(&self) -> Option<ContinuationMismatch> {
        match self.diagnostic {
            Some(AdapterDiagnostic::Continuation(reason)) => Some(reason),
            _ => None,
        }
    }

    pub(in crate::protocol::adapter) const fn misplaced_continuation_reasoning() -> Self {
        Self {
            message: "reasoning after new input does not belong to the saved assistant turn",
            parameter: Some("input"),
            ..Self::invalid_request()
        }
    }

    pub(crate) const fn unsupported_binding() -> Self {
        Self {
            code: error_codes::ADAPTER_BINDING_UNSUPPORTED,
            message: "the selected adapter cannot serve this client protocol",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(in crate::protocol::adapter) const fn unsupported_tool() -> Self {
        Self {
            code: error_codes::ADAPTER_TOOL_UNSUPPORTED,
            message: "the selected source adapter cannot represent the requested tool type or format",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn reasoning_unsupported() -> Self {
        Self {
            code: error_codes::ADAPTER_REASONING_UNSUPPORTED,
            message: "the selected source adapter does not expose reasoning for this binding",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn persistent_clock_unavailable() -> Self {
        Self {
            message: "Persistent is temporarily unavailable: the provider rejected the clock tool. Select Max or refresh the model list.",
            ..Self::reasoning_unsupported()
        }
    }

    pub(crate) fn with_reasoning_rejection(
        mut self,
        detail: crate::usage::ReasoningRejection,
    ) -> Self {
        self.diagnostic = Some(AdapterDiagnostic::Reasoning(detail));
        self
    }

    pub(crate) fn reasoning_rejection(&self) -> Option<crate::usage::ReasoningRejection> {
        match self.diagnostic {
            Some(AdapterDiagnostic::Reasoning(detail)) => Some(detail),
            _ => None,
        }
    }

    pub(crate) const fn reasoning_metadata_conflict() -> Self {
        Self {
            code: error_codes::ADAPTER_METADATA_CONFLICT,
            message: "the source route and model reference declare incompatible reasoning effort levels",
            parameter: Some("reasoning.effort"),
            diagnostic: None,
        }
    }

    pub(crate) const fn output_limit_exceeded(parameter: &'static str) -> Self {
        Self {
            message: "the requested output token limit exceeds the selected route's declared maximum",
            parameter: Some(parameter),
            ..Self::invalid_request()
        }
    }

    pub(crate) const fn upstream_response_invalid() -> Self {
        Self {
            code: error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID,
            message: "the upstream response cannot be represented by the selected client protocol",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn upstream_tool_arguments_invalid() -> Self {
        Self {
            code: error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID,
            message: "tool call arguments do not match the declared JSON Schema",
            parameter: Some("output.run_officejs.args.schema"),
            diagnostic: None,
        }
    }

    pub(crate) const fn tool_schema_invalid() -> Self {
        Self {
            message: "function tool parameters contain an invalid or unsupported JSON Schema",
            parameter: Some("tools.parameters"),
            ..Self::invalid_request()
        }
    }

    pub(crate) const fn upstream_tool_arguments_json_invalid() -> Self {
        Self {
            code: error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID,
            message: "function tool arguments must be one complete JSON object; for script or command strings use the explicit relay-function-string-v1 frame instead of nested JSON escaping",
            parameter: None,
            diagnostic: None,
        }
    }

    pub(crate) const fn upstream_tool_arguments_json_incomplete() -> Self {
        Self {
            message: "function tool arguments must be one complete JSON object; the inner JSON ended before the object or string was complete; no client tool was released",
            ..Self::upstream_tool_arguments_json_invalid()
        }
    }

    pub(crate) const fn upstream_tool_arguments_json_syntax_invalid() -> Self {
        Self {
            message: "function tool arguments must be one complete JSON object; the inner JSON has invalid syntax, escaping, or extra code; use the explicit relay-function-string-v1 frame for script strings",
            ..Self::upstream_tool_arguments_json_invalid()
        }
    }

    pub(crate) const fn upstream_tool_arguments_frame_invalid() -> Self {
        Self {
            code: error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID,
            message: "function string arguments need one frame header with field and args, followed by a newline and the exact string value; do not repeat the field in args",
            parameter: Some("output.run_officejs.args.frame"),
            diagnostic: None,
        }
    }

    pub(crate) const fn upstream_stream_invalid() -> Self {
        Self {
            code: error_codes::ADAPTER_UPSTREAM_STREAM_INVALID,
            message: "the upstream stream is incomplete, invalid, or cannot be represented by the selected client protocol",
            parameter: None,
            diagnostic: None,
        }
    }
}

impl fmt::Display for AdapterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)?;
        if let Some(parameter) = self
            .parameter
            .filter(|parameter| parameter.starts_with("output.run_officejs"))
        {
            let stage = if parameter.starts_with("output.run_officejs.args") {
                "tool_arguments"
            } else if parameter == "output.run_officejs.tool"
                || parameter == "output.run_officejs.call_id"
            {
                "tool_identity"
            } else {
                "tool_envelope"
            };
            write!(
                formatter,
                " (failure_stage={stage}, repair_skipped=executable_tool)"
            )?;
        }
        if let Some(AdapterDiagnostic::Json(diagnostic)) = self.diagnostic {
            write!(
                formatter,
                " (json_reason={}, payload_shape={}, parse_line={}, parse_column={}, payload_bytes={})",
                diagnostic.reason,
                diagnostic.shape,
                diagnostic.line,
                diagnostic.column,
                diagnostic.bytes
            )?;
        }
        if let Some(AdapterDiagnostic::Shape(diagnostic)) = self.diagnostic {
            write!(
                formatter,
                " (payload_shape={}, payload_fields={}, rejected_field={}, rejected_shape={})",
                diagnostic.shape,
                diagnostic.fields,
                diagnostic.rejected_field,
                diagnostic.rejected_shape
            )?;
        }
        if let Some(AdapterDiagnostic::Schema(diagnostic)) = self.diagnostic {
            write!(
                formatter,
                " (schema_phase={}, schema_keyword={}, schema_depth={}, instance_depth={})",
                diagnostic.phase,
                diagnostic.keyword,
                diagnostic.schema_depth,
                diagnostic.instance_depth
            )?;
        }
        if let Some(AdapterDiagnostic::ToolIdentity(reason)) = self.diagnostic {
            write!(formatter, " (tool_identity_reason={reason})")?;
        }
        if let Some(AdapterDiagnostic::Snapshot(diagnostic)) = self.diagnostic {
            write!(
                formatter,
                " (item_kind={}, snapshot_reason={}, before={}, after={})",
                diagnostic.item_kind, diagnostic.reason, diagnostic.before, diagnostic.after
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for AdapterError {}

pub type AdapterResult<T> = std::result::Result<T, AdapterError>;
