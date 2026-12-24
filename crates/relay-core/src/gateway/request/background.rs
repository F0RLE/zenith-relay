use crate::protocol::client_metadata::TURN_METADATA_HEADER;
use crate::runtime::{CodexBackgroundTask, CodexMemoryStage};
use axum::http::HeaderMap;
use serde_json::{Value, json};

pub(in crate::gateway) const CODEX_MEMORY_DISABLED_MESSAGE: &str =
    "This memory stage is disabled in Relay";

impl CodexBackgroundTask {
    pub(in crate::gateway) fn blocked_response(self, request_id: &str) -> Value {
        json!({
            "id": format!("resp_relay_blocked_{request_id}"),
            "object": "response",
            "status": "completed",
            "output": [],
            "usage": {"input_tokens": 0, "output_tokens": 0, "total_tokens": 0},
            "metadata": {"zenith_relay": {"blocked": true, "request_type": self.origin()}}
        })
    }

    pub(in crate::gateway) fn blocked_completion(
        self,
        request_id: &str,
        stream_id: Option<&str>,
    ) -> Value {
        let mut event = json!({
            "type": "response.completed",
            "response": self.blocked_response(request_id),
        });
        if let Some(stream_id) = stream_id {
            event["stream_id"] = json!(stream_id);
        }
        event
    }
}

/// Classifies only explicit ChatGPT/Codex background operations. A model name,
/// reasoning effort, or ordinary client originator is deliberately insufficient
/// evidence because users can select those values manually.
pub(in crate::gateway) fn codex_background_request_kind(
    headers: &HeaderMap,
    request: &Value,
) -> Option<CodexBackgroundTask> {
    let metadata = background_metadata(headers, request);
    let has_codex_identity = codex_background_client(headers) || !metadata.is_empty();
    if !has_codex_identity {
        return None;
    }
    for document in &metadata {
        if let Some(kind) = metadata_kind_value(document) {
            return Some(kind);
        }
    }
    if let Some(kind) = headers
        .get("x-openai-subagent")
        .and_then(|header_value| header_value.to_str().ok())
        .and_then(metadata_kind_text)
    {
        return Some(kind);
    }
    // Prompt text is only a fallback when the client already sent turn metadata
    // or a subagent marker but omitted the structured operation. A normal
    // ChatGPT turn carries the same marker with request_kind=turn and must not
    // match from its originator or an ordinary prompt.
    if metadata.is_empty() && !headers.contains_key("x-openai-subagent") {
        return None;
    }
    ["input", "instructions"]
        .into_iter()
        .filter_map(|key| request.get(key))
        .find_map(prompt_background_kind_in_value)
}

fn codex_background_client(headers: &HeaderMap) -> bool {
    let originator = headers
        .get("originator")
        .and_then(|header_value| header_value.to_str().ok())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if originator.contains("codex")
        || matches!(originator.as_str(), "chatgpt desktop" | "chatgptdesktop")
    {
        return true;
    }
    headers
        .get("user-agent")
        .and_then(|header_value| header_value.to_str().ok())
        .map(|user_agent| user_agent.trim().to_ascii_lowercase())
        .is_some_and(|user_agent| {
            user_agent.starts_with("chatgptdesktop/")
                || user_agent.starts_with("codex desktop/")
                || user_agent.starts_with("codex-tui/")
                || user_agent.starts_with("codex_cli_rs/")
        })
}

fn background_metadata(headers: &HeaderMap, request: &Value) -> Vec<Value> {
    let mut documents = Vec::new();
    if let Some(metadata) = headers
        .get(TURN_METADATA_HEADER)
        .and_then(|header_value| header_value.to_str().ok())
        .and_then(parse_metadata_text)
    {
        documents.push(metadata);
    }
    if let Some(client_metadata) = request
        .get("client_metadata")
        .filter(|metadata_value| metadata_value.is_object())
    {
        if let Some(metadata) = client_metadata
            .get(TURN_METADATA_HEADER)
            .and_then(parse_metadata_value)
        {
            documents.push(metadata);
        }
        if client_metadata.as_object().is_some_and(|metadata_object| {
            metadata_object
                .keys()
                .any(|key| metadata_operation_key(key))
        }) {
            documents.push(client_metadata.clone());
        }
    }
    documents
}

fn metadata_operation_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "request_type"
            | "requesttype"
            | "request_kind"
            | "subagent_kind"
            | "task_type"
            | "tasktype"
            | "purpose"
            | "operation"
            | "kind"
            | "feature"
            | "thread_source"
            | "threadsource"
            | "turn_trigger"
            | "turntrigger"
    )
}

fn parse_metadata_text(metadata_text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(metadata_text)
        .ok()
        .or_else(|| {
            metadata_kind_text(metadata_text).map(|kind| Value::String(kind.origin().into()))
        })
}

fn parse_metadata_value(metadata_value: &Value) -> Option<Value> {
    match metadata_value {
        Value::String(text) => parse_metadata_text(text),
        Value::Object(_) | Value::Array(_) => Some(metadata_value.clone()),
        _ => None,
    }
}

fn metadata_kind_value(metadata_value: &Value) -> Option<CodexBackgroundTask> {
    match metadata_value {
        Value::String(text) => metadata_kind_text(text),
        // Codex extraction also declares thread_source=memory_consolidation;
        // the explicit request kind distinguishes phase 1 from phase 2.
        Value::Object(object)
            if object.get("request_kind").and_then(Value::as_str) == Some("memory") =>
        {
            Some(CodexBackgroundTask::Memory(CodexMemoryStage::Extraction))
        }
        Value::Object(object) => object.iter().find_map(|(key, nested_value)| {
            let relevant = metadata_operation_key(key);
            if relevant && let Some(kind) = nested_value.as_str().and_then(metadata_kind_text) {
                return Some(kind);
            }
            if nested_value.is_object() || nested_value.is_array() {
                metadata_kind_value(nested_value)
            } else {
                None
            }
        }),
        Value::Array(metadata_values) => metadata_values.iter().find_map(|nested_value| {
            if nested_value.is_object() || nested_value.is_array() {
                metadata_kind_value(nested_value)
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn metadata_kind_text(text: &str) -> Option<CodexBackgroundTask> {
    let normalized = text.trim().to_ascii_lowercase().replace('-', "_");
    let normalized = normalized.replace(' ', "_");
    match normalized.as_str() {
        "memory_consolidation" => {
            Some(CodexBackgroundTask::Memory(CodexMemoryStage::Consolidation))
        }
        "activity_summary" | "summarize_activity" | "thread_summary" | "thread_description" => {
            Some(CodexBackgroundTask::ActivitySummary)
        }
        "task_title"
        | "generate_title"
        | "title_generation"
        | "thread_title"
        | "thread_title_reconsideration" => Some(CodexBackgroundTask::TaskTitle),
        _ => None,
    }
}

fn prompt_background_kind(text: &str) -> Option<CodexBackgroundTask> {
    let normalized = text.trim().to_ascii_lowercase();
    const ACTIVITY_PREFIXES: &[&str] = &[
        "summarize the activity",
        "summarise the activity",
        "you write the one-line activity update",
        "you are in a fork of an existing codex thread.",
    ];
    if ACTIVITY_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return Some(CodexBackgroundTask::ActivitySummary);
    }
    const TITLE_PREFIXES: &[&str] = &[
        "generate a concise title for this task",
        "generate a title for this task",
        "generate a concise, single-line task title",
        "you are a helpful assistant. you will be presented with a user prompt, and your job is to provide a short title",
        "you are in a fork of a voice chat.",
    ];
    if TITLE_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return Some(CodexBackgroundTask::TaskTitle);
    }
    None
}

fn prompt_background_kind_in_value(request_value: &Value) -> Option<CodexBackgroundTask> {
    match request_value {
        Value::String(text) => prompt_background_kind(text),
        Value::Array(array_values) => array_values
            .iter()
            .find_map(prompt_background_kind_in_value),
        Value::Object(object) => object.values().find_map(prompt_background_kind_in_value),
        _ => None,
    }
}
