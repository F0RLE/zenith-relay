//! Request-local Claude Code MCP tool aliases.
//!
//! Claude Code presents third-party tools as `mcp__<server>__<tool>` names.
//! OAuth requests that carry ordinary custom tool names are rewritten to that
//! shape and restored on the response, including streamed tool blocks.

use reqwest::header::CONTENT_LENGTH;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

const MAX_ALIAS_STATE: usize = 1024;
const MAX_TOOL_NAME: usize = 64;
const BUILTIN_TOOLS: &[&str] = &["web_search", "code_execution", "text_editor", "computer"];
const SERVER_TOOL_PREFIXES: &[&str] = &[
    "advisor_",
    "agent_toolset_",
    "bash_",
    "code_execution_",
    "computer_",
    "memory_",
    "text_editor_",
    "tool_search_tool_",
    "web_fetch_",
    "web_search_",
];
const WORDS: &[&str] = &[
    "amber", "anchor", "apple", "arrow", "aspen", "atlas", "badge", "baker", "beach", "berry",
    "birch", "blade", "bloom", "brook", "cabin", "camel", "canyon", "cedar", "chalk", "chess",
    "cider", "cliff", "cloud", "clover", "coral", "crane", "creek", "crown", "daisy", "delta",
    "dune", "eagle", "ember", "fable", "fern", "field", "finch", "flame", "flint", "forest",
    "frost", "garden", "glade", "grain", "grove", "harbor", "hazel", "honey", "island", "ivory",
    "jade", "juniper", "kelp", "lake", "larch", "leaf", "lemon", "lily", "linden", "lotus",
    "maple", "meadow", "mint", "moss", "oak", "ocean",
];

static ALIAS_STATE: LazyLock<Mutex<HashMap<(String, String), AliasMap>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Debug, Default)]
pub(crate) struct AliasMap {
    forward: HashMap<String, String>,
    reverse: HashMap<String, String>,
}

impl AliasMap {
    pub(crate) fn is_empty(&self) -> bool {
        self.reverse.is_empty()
    }

    fn restore_name(&self, name: &str) -> Option<String> {
        if let Some(original) = self.reverse.get(name) {
            return (original != name).then(|| original.clone());
        }
        // Models occasionally repeat the virtual server prefix. Recover a
        // unique declared alias suffix without guessing across tools.
        let mut matches = self
            .reverse
            .iter()
            .filter(|(alias, original)| alias != original && name.ends_with(alias.as_str()))
            .map(|(_, original)| original.clone());
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClaudeToolAliases {
    pub(crate) account_key: String,
    pub(crate) map: AliasMap,
}

pub(crate) fn remember(account_key: &str, message_id: &str, map: &AliasMap) {
    if account_key.is_empty() || message_id.is_empty() || map.is_empty() {
        return;
    }
    let mut state = crate::poison::mutex(&ALIAS_STATE);
    let key = (account_key.to_string(), message_id.to_string());
    if state.len() >= MAX_ALIAS_STATE
        && !state.contains_key(&key)
        && let Some(evicted) = state.keys().next().cloned()
    {
        state.remove(&evicted);
    }
    state.insert(key, map.clone());
}

fn lookup(account_key: &str, message_id: &str) -> Option<AliasMap> {
    crate::poison::mutex(&ALIAS_STATE)
        .get(&(account_key.to_string(), message_id.to_string()))
        .cloned()
}

pub(crate) fn apply(
    body: &mut Value,
    account_key: &str,
    previous_message_id: Option<&str>,
) -> Option<ClaudeToolAliases> {
    let map = if let Some(previous) = previous_message_id
        && let Some(map) = lookup(account_key, previous)
    {
        map
    } else {
        build_map(body, account_key)
    };
    if map.is_empty() {
        return None;
    }
    rewrite_request(body, &map);
    Some(ClaudeToolAliases {
        account_key: account_key.to_string(),
        map,
    })
}

fn build_map(body: &Value, account_key: &str) -> AliasMap {
    let mut reserved: HashSet<String> = BUILTIN_TOOLS
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    let mut protected = HashSet::new();
    let mut passthrough = Vec::new();
    let mut forward = HashMap::new();
    let mut reverse = HashMap::new();

    let tools = body.get("tools").and_then(Value::as_array);
    if let Some(tools) = tools {
        for tool in tools {
            let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
            if !name.is_empty() {
                reserved.insert(name.to_string());
            }
            if is_server_tool(tool) && !name.is_empty() {
                protected.insert(name.to_string());
            }
        }
    }
    let inline_names = inline_tool_names(body);
    for name in &inline_names {
        reserved.insert(name.clone());
    }

    if let Some(tools) = tools {
        for tool in tools {
            if is_server_tool(tool) {
                continue;
            }
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.is_empty() || forward.contains_key(name) {
                continue;
            }
            if is_mcp_tool_name(name) {
                passthrough.push(name.to_string());
                continue;
            }
            if let Some(alias) = allocate_alias(account_key, name, &reserved) {
                reserved.insert(alias.clone());
                forward.insert(name.to_string(), alias.clone());
                reverse.entry(alias).or_insert_with(|| name.to_string());
            }
        }
    }
    for name in inline_names {
        if name.is_empty() || protected.contains(&name) || forward.contains_key(&name) {
            continue;
        }
        if is_mcp_tool_name(&name) {
            passthrough.push(name);
            continue;
        }
        if let Some(alias) = allocate_alias(account_key, &name, &reserved) {
            reserved.insert(alias.clone());
            forward.insert(name.clone(), alias.clone());
            reverse.entry(alias).or_insert(name);
        }
    }
    if !forward.is_empty() {
        for name in passthrough {
            reverse.entry(name.clone()).or_insert(name);
        }
    }
    AliasMap { forward, reverse }
}

fn inline_tool_names(body: &Value) -> Vec<String> {
    let mut names = Vec::new();
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return names;
    };
    for message in messages {
        let Some(content) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for part in content {
            if part.get("type").and_then(Value::as_str) != Some("tool_addition")
                || part.pointer("/tool/type").and_then(Value::as_str) != Some("tool_definition")
            {
                continue;
            }
            let Some(definition) = part.pointer("/tool/definition") else {
                continue;
            };
            if is_server_tool(definition) {
                continue;
            }
            if let Some(name) = definition.get("name").and_then(Value::as_str)
                && !name.is_empty()
            {
                names.push(name.to_string());
            }
        }
    }
    names
}

fn is_server_tool(tool: &Value) -> bool {
    tool.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| {
            let kind = kind.trim().to_ascii_lowercase();
            SERVER_TOOL_PREFIXES
                .iter()
                .any(|prefix| kind.starts_with(prefix))
        })
}

fn is_mcp_tool_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > MAX_TOOL_NAME
        || !name.starts_with("mcp__")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return false;
    }
    let Some(rest) = name.strip_prefix("mcp__") else {
        return false;
    };
    let Some((server, tool)) = rest.split_once("__") else {
        return false;
    };
    !server.is_empty() && !tool.is_empty()
}

fn digest(account_key: &str, purpose: &str, original: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"relay-claude-mcp-alias-v1\0");
    hasher.update(account_key.as_bytes());
    hasher.update([0]);
    hasher.update(purpose.as_bytes());
    hasher.update([0]);
    hasher.update(original.as_bytes());
    hasher.finalize().into()
}

fn word(digest: &[u8; 32], offset: usize, attempt: usize) -> &'static str {
    let index = usize::from(u16::from_be_bytes([digest[offset], digest[offset + 1]]));
    WORDS[(index + attempt) % WORDS.len()]
}

fn server_component(account_key: &str) -> String {
    let digest = digest(account_key, "server", "");
    format!("{}_{}", word(&digest, 0, 0), word(&digest, 2, 0))
}

fn semantic_suffix(original: &str, max_len: usize) -> String {
    let mut result = String::new();
    let mut pending_separator = false;
    for ch in original.chars() {
        let valid = ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
        if !valid {
            pending_separator = !result.is_empty();
            continue;
        }
        if pending_separator && result.len() + 1 < max_len {
            result.push('_');
        }
        pending_separator = false;
        if result.len() >= max_len {
            break;
        }
        result.push(ch);
    }
    let trimmed = result.trim_matches(['_', '-']);
    if trimmed.is_empty() {
        "tool".to_string()
    } else {
        trimmed.to_string()
    }
}

fn allocate_alias(account_key: &str, original: &str, reserved: &HashSet<String>) -> Option<String> {
    let server = server_component(account_key);
    let digest = digest(account_key, "tool", original);
    let base = usize::from(u16::from_be_bytes([digest[0], digest[1]])) % WORDS.len();
    for attempt in 0..WORDS.len() {
        let tool_id = WORDS[(base + attempt) % WORDS.len()];
        let prefix = format!("mcp__{server}__{tool_id}_");
        let max_semantic = MAX_TOOL_NAME.saturating_sub(prefix.len()).max(1);
        let alias = format!("{prefix}{}", semantic_suffix(original, max_semantic));
        if !reserved.contains(&alias) {
            return Some(alias);
        }
    }
    None
}

fn rewrite_request(body: &mut Value, map: &AliasMap) {
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            if is_server_tool(tool) {
                continue;
            }
            let Some(name) = tool.get("name").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if let Some(alias) = map.forward.get(&name) {
                tool["name"] = Value::String(alias.clone());
            }
            if let Some(object) = tool.as_object_mut()
                && object.get("type").is_some_and(Value::is_string)
            {
                object.remove("type");
            }
        }
    }
    if body.pointer("/tool_choice/type").and_then(Value::as_str) == Some("tool")
        && let Some(name) = body
            .pointer("/tool_choice/name")
            .and_then(Value::as_str)
            .map(str::to_owned)
        && let Some(alias) = map.forward.get(&name)
    {
        body["tool_choice"]["name"] = Value::String(alias.clone());
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
                for part in content {
                    rewrite_block(part, map);
                }
            }
        }
    }
}

fn rewrite_block(part: &mut Value, map: &AliasMap) {
    match part.get("type").and_then(Value::as_str) {
        Some("tool_use") => {
            rename_field(part, "name", &map.forward);
        }
        Some("tool_reference") => {
            rename_field(part, "tool_name", &map.forward);
        }
        Some("tool_result") => {
            if let Some(content) = part.get_mut("content").and_then(Value::as_array_mut) {
                for nested in content {
                    if nested.get("type").and_then(Value::as_str) == Some("tool_reference") {
                        rename_field(nested, "tool_name", &map.forward);
                    }
                }
            }
        }
        Some("tool_search_tool_result") => {
            if let Some(refs) = part
                .pointer_mut("/content/tool_references")
                .and_then(Value::as_array_mut)
            {
                for reference in refs {
                    if reference.get("type").and_then(Value::as_str) == Some("tool_reference") {
                        rename_field(reference, "tool_name", &map.forward);
                    }
                }
            }
        }
        Some("tool_addition" | "tool_removal") => {
            match part.pointer("/tool/type").and_then(Value::as_str) {
                Some("tool_reference") => {
                    if let Some(tool) = part.get_mut("tool") {
                        rename_field(tool, "name", &map.forward);
                    }
                }
                Some("tool_definition")
                    if part.get("type").and_then(Value::as_str) == Some("tool_addition") =>
                {
                    if let Some(definition) = part.pointer_mut("/tool/definition")
                        && !is_server_tool(definition)
                    {
                        rename_field(definition, "name", &map.forward);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn rename_field(value: &mut Value, field: &str, map: &HashMap<String, String>) {
    let Some(name) = value.get(field).and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    if let Some(alias) = map.get(&name) {
        value[field] = Value::String(alias.clone());
    }
}

fn restore_value(value: &mut Value, map: &AliasMap) -> bool {
    let mut changed = false;
    match value {
        Value::Object(object) => {
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match kind.as_deref() {
                Some("tool_use") => {
                    changed |= restore_field(object, "name", map);
                }
                Some("tool_reference") => {
                    changed |= restore_field(object, "tool_name", map);
                }
                _ => {}
            }
            for child in object.values_mut() {
                changed |= restore_value(child, map);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= restore_value(item, map);
            }
        }
        _ => {}
    }
    changed
}

fn restore_field(object: &mut Map<String, Value>, field: &str, map: &AliasMap) -> bool {
    let Some(name) = object.get(field).and_then(Value::as_str).map(str::to_owned) else {
        return false;
    };
    let Some(original) = map.restore_name(&name) else {
        return false;
    };
    object.insert(field.to_string(), Value::String(original));
    true
}

fn observe_message_id(value: &Value, aliases: &ClaudeToolAliases) {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/message/id").and_then(Value::as_str));
    if let Some(id) = id {
        remember(&aliases.account_key, id, &aliases.map);
    }
}

fn restore_event(event: &[u8], aliases: &ClaudeToolAliases) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(event).ok()?;
    let mut changed = false;
    let mut output = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let trimmed = line.trim_start();
        let Some(payload) = trimmed.strip_prefix("data:") else {
            output.push_str(line);
            continue;
        };
        let payload = payload.trim();
        if payload.is_empty() {
            output.push_str(line);
            continue;
        }
        let Ok(mut value) = serde_json::from_str::<Value>(payload) else {
            output.push_str(line);
            continue;
        };
        observe_message_id(&value, aliases);
        if restore_value(&mut value, &aliases.map) {
            changed = true;
            output.push_str("data: ");
            output.push_str(&serde_json::to_string(&value).ok()?);
        } else {
            output.push_str(line);
        }
    }
    changed.then(|| output.into_bytes())
}

fn restore_json(body: &[u8], aliases: &ClaudeToolAliases) -> Option<Vec<u8>> {
    let mut value = serde_json::from_slice::<Value>(body).ok()?;
    observe_message_id(&value, aliases);
    restore_value(&mut value, &aliases.map).then(|| serde_json::to_vec(&value).ok())?
}

pub(crate) struct AliasDecoder {
    aliases: ClaudeToolAliases,
}

impl AliasDecoder {
    pub(crate) fn new(aliases: ClaudeToolAliases) -> Self {
        Self { aliases }
    }

    pub(crate) fn response(self, upstream: reqwest::Response) -> reqwest::Response {
        if self.aliases.map.is_empty() {
            return upstream;
        }
        let status = upstream.status();
        let version = upstream.version();
        let url = upstream.url().clone();
        let mut headers = upstream.headers().clone();
        headers.remove(CONTENT_LENGTH);
        let extensions = upstream.extensions().clone();
        let stream = upstream
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
        let aliases = self.aliases;
        let chunks = futures_util::stream::try_unfold(
            (upstream, Vec::<u8>::new(), false),
            move |(mut upstream, mut pending, done)| {
                let aliases = aliases.clone();
                async move {
                    if done {
                        return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(None);
                    }
                    let chunk = upstream
                        .chunk()
                        .await
                        .map_err(reqwest::Error::without_url)?;
                    let eof = chunk.is_none();
                    if let Some(chunk) = chunk {
                        pending.extend_from_slice(&chunk);
                    }
                    let mut output = Vec::new();
                    if stream {
                        while let Some(boundary) = event_boundary(&pending) {
                            let event = pending.drain(..boundary).collect::<Vec<_>>();
                            let restored = restore_event(&event, &aliases).unwrap_or(event);
                            output.extend_from_slice(&restored);
                        }
                        if eof && !pending.is_empty() {
                            let event = std::mem::take(&mut pending);
                            let restored = restore_event(&event, &aliases).unwrap_or(event);
                            output.extend_from_slice(&restored);
                        }
                    } else if eof {
                        let body = std::mem::take(&mut pending);
                        output = restore_json(&body, &aliases).unwrap_or(body);
                    }
                    if output.is_empty() && !eof {
                        return Ok(Some((axum::body::Bytes::new(), (upstream, pending, done))));
                    }
                    if output.is_empty() && eof {
                        return Ok(None);
                    }
                    Ok(Some((
                        axum::body::Bytes::from(output),
                        (upstream, pending, eof),
                    )))
                }
            },
        );
        let body = reqwest::Body::wrap_stream(chunks);
        let mut response: reqwest::Response = reqwest::ResponseBuilderExt::url(
            axum::http::Response::builder()
                .status(status)
                .version(version),
            url,
        )
        .body(body)
        .expect("alias decoder response")
        .into();
        *response.headers_mut() = headers;
        *response.extensions_mut() = extensions;
        response
    }
}

fn event_boundary(bytes: &[u8]) -> Option<usize> {
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] == b'\n' && bytes[index + 1] == b'\n' {
            return Some(index + 2);
        }
        if index + 3 < bytes.len() && &bytes[index..index + 4] == b"\r\n\r\n" {
            return Some(index + 4);
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body() -> Value {
        json!({
            "tools": [
                {"name": "lookup", "input_schema": {"type": "object"}},
                {"name": "mcp__existing__tool", "input_schema": {"type": "object"}},
                {"type": "web_search_20250305", "name": "web_search"}
            ],
            "tool_choice": {"type": "tool", "name": "lookup"},
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                        {"type": "tool_reference", "tool_name": "lookup"}
                    ]}
                ]}
            ]
        })
    }

    #[test]
    fn aliases_custom_tools_and_restores_response_names() {
        let mut request = body();
        let aliases = apply(&mut request, "account-a", None).unwrap();
        let alias = request["tools"][0]["name"].as_str().unwrap();
        assert!(alias.starts_with("mcp__"));
        assert_ne!(alias, "lookup");
        assert!(request["tools"][0].get("type").is_none());
        assert_eq!(request["tools"][1]["name"], "mcp__existing__tool");
        assert_eq!(request["tools"][2]["name"], "web_search");
        assert_eq!(request["tool_choice"]["name"], alias);
        assert_eq!(request["messages"][0]["content"][0]["name"], alias);
        assert_eq!(
            request["messages"][1]["content"][0]["content"][0]["tool_name"],
            alias
        );

        let mut response = json!({"content": [
            {"type": "tool_use", "id": "toolu_2", "name": alias, "input": {}}
        ]});
        assert!(restore_value(&mut response, &aliases.map));
        assert_eq!(response["content"][0]["name"], "lookup");
    }

    #[test]
    fn aliases_are_account_scoped_and_stable() {
        let mut first = body();
        let mut second = body();
        let a = apply(&mut first, "account-a", None).unwrap();
        let b = apply(&mut second, "account-b", None).unwrap();
        assert_ne!(
            first["tools"][0]["name"].as_str().unwrap(),
            second["tools"][0]["name"].as_str().unwrap()
        );
        assert_ne!(a.map.reverse, b.map.reverse);
        let mut again = body();
        let c = apply(&mut again, "account-a", None).unwrap();
        assert_eq!(first["tools"][0]["name"], again["tools"][0]["name"]);
        assert_eq!(a.map.reverse, c.map.reverse);
    }

    #[tokio::test]
    async fn decoder_restores_streamed_tool_alias_and_remembers_message_id() {
        let mut request = body();
        let aliases = apply(&mut request, "account-stream", None).unwrap();
        let alias = request["tools"][0]["name"].as_str().unwrap().to_string();
        let event = format!(
            "event: content_block_start\ndata: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"{alias}\",\"input\":{{}}}}}}\n\n"
        );
        let http = reqwest::ResponseBuilderExt::url(
            axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream"),
            url::Url::parse("https://api.anthropic.com/v1/messages").unwrap(),
        )
        .body(reqwest::Body::from(event))
        .unwrap();
        let response: reqwest::Response = http.into();
        let bytes = AliasDecoder::new(aliases)
            .response(response)
            .bytes()
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains("\"name\":\"lookup\""));
    }

    #[test]
    fn thread_continuation_reuses_remembered_alias_state() {
        let mut initial = body();
        let aliases = apply(&mut initial, "account-a", None).unwrap();
        let alias = initial["tools"][0]["name"].as_str().unwrap().to_string();
        remember("account-a", "msg_prev", &aliases.map);
        let mut continuation = json!({
            "thread": {"type": "continue", "previous_message_id": "msg_prev"},
            "messages": [{"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}
            ]}]
        });
        let reused = apply(&mut continuation, "account-a", Some("msg_prev")).unwrap();
        assert_eq!(reused.map.reverse, aliases.map.reverse);
        let mut response = json!({"content": [
            {"type": "tool_use", "id": "toolu_3", "name": alias, "input": {}}
        ]});
        assert!(restore_value(&mut response, &reused.map));
        assert_eq!(response["content"][0]["name"], "lookup");
    }
}
