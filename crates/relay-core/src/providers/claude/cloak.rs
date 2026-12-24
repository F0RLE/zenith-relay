//! Claude Code OAuth body cloaking.
//!
//! The functions here mirror the observable request shape of a shipped Claude
//! Code CLI: billing header, system identity, credential metadata, currentDate
//! reminder, context management, diagnostics, beta order and CCH signature.

use super::mcp;
use crate::providers::client_profile::{CLAUDE_BETA_ORDER, ClientProfile, CredentialKind};
use reqwest::header::HeaderMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

const CURRENT_DATE_PREFIX: &str = "<system-reminder>\nAs you answer the user's questions, you can use the following context:\n# currentDate\nToday's date is ";
const CONTEXT_MANAGEMENT: &str = r#"{"edits":[{"type":"clear_thinking_20251015","keep":"all"}]}"#;
const BILLING_PREFIX: &str = "x-anthropic-billing-header:";
const FINGERPRINT_SALT: &str = "59cf53e54c78";
const CCH_SEED: u64 = 0x4D659218_E32A3268;
const DATE_PIN_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

static DATE_PINS: LazyLock<Mutex<HashMap<String, (String, u64)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Debug)]
pub(crate) struct CloakOutcome {
    #[allow(dead_code)]
    pub body: Value,
    pub body_bytes: Vec<u8>,
    pub betas: Vec<String>,
    pub session_id: String,
    pub prompt_id: String,
    pub client_request_id: String,
    pub aliases: Option<mcp::ClaudeToolAliases>,
}

#[derive(Clone, Debug)]
struct SystemBlock {
    text: String,
    cache_control: Option<Value>,
}

pub(crate) fn apply(
    body: &mut Value,
    profile: &ClientProfile,
    incoming_headers: &HeaderMap,
    count_tokens: bool,
    now_ms: u64,
) -> CloakOutcome {
    let Some(cloak) = profile.body_cloak().claude.as_ref() else {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        return CloakOutcome {
            body: body.clone(),
            body_bytes: bytes,
            betas: Vec::new(),
            session_id: profile.stable_ids().session_id().to_string(),
            prompt_id: String::new(),
            client_request_id: String::new(),
            aliases: None,
        };
    };
    let conversation_seed = conversation_seed(incoming_headers, body);
    let session_id = profile.claude_session_id(&conversation_seed);
    let prompt_text = first_user_text(body);
    let prompt_id = profile.claude_prompt_id(&conversation_seed, &prompt_text);
    let body_digest = Sha256::digest(serde_json::to_vec(body).unwrap_or_default());
    let client_request_id = profile.claude_request_id(&session_id, &body_digest);
    let oauth = profile.credential_kind() == CredentialKind::OAuthGrant;
    let cache_control = cache_control_value(cloak.cache_control_ttl);
    let caller_system = collect_caller_system_blocks(body);
    let version = profile.software().app_version.clone();
    let billing = billing_header(
        &version,
        &prompt_text,
        &prompt_id,
        count_tokens,
        is_probe_or_helper(body),
    );

    let mut system_blocks = vec![
        json!({"type": "text", "text": billing}),
        text_block(cloak.system_identity, cache_control.as_ref()),
    ];
    if !cloak.relocate_system_prompt {
        for block in &caller_system {
            system_blocks.push(text_block(
                &block.text,
                block.cache_control.as_ref().or(cache_control.as_ref()),
            ));
        }
    }
    body["system"] = Value::Array(system_blocks);

    if cloak.relocate_system_prompt && !caller_system.is_empty() {
        relocate_caller_system(body, &caller_system, cache_control.as_ref());
    }
    if cloak.current_date_reminder {
        let date = pinned_date(profile, &session_id, now_ms);
        inject_current_date(body, &date, cache_control.as_ref());
    }
    if cloak.metadata_user_id {
        let metadata = body
            .as_object_mut()
            .expect("validated Messages body")
            .entry("metadata")
            .or_insert_with(|| Value::Object(Map::new()));
        if !metadata.is_object() {
            *metadata = Value::Object(Map::new());
        }
        let user_id = json!({
            "device_id": profile.stable_ids().device_id(),
            "account_uuid": profile.stable_ids().account_uuid(),
            "session_id": session_id,
            "cc_entrypoint": "cli",
        });
        metadata["user_id"] = Value::String(
            serde_json::to_string(&user_id).expect("metadata user_id is serializable"),
        );
    }
    if cloak.context_management {
        inject_context_management(body);
    }
    let previous_message_id = body
        .pointer("/thread/previous_message_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    if cloak.diagnostics && !count_tokens {
        if !body.get("diagnostics").is_some_and(Value::is_object) {
            body["diagnostics"] = json!({"previous_message_id": previous_message_id});
        } else if let Some(diagnostics) = body["diagnostics"].as_object_mut()
            && (previous_message_id.is_some() || !diagnostics.contains_key("previous_message_id"))
        {
            diagnostics.insert(
                "previous_message_id".to_string(),
                previous_message_id
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            );
        }
    }
    apply_thinking_display(body);
    let aliases = if cloak.mcp_tool_aliases {
        mcp::apply(body, profile.account_key(), previous_message_id.as_deref())
    } else {
        None
    };

    ensure_cache_control_breakpoints(body, cache_control.as_ref());
    normalize_breakpoints(body);
    normalize_cache_control_scope(body);
    let betas = build_betas(body, incoming_headers, profile, count_tokens, oauth);
    let mut body_bytes = serde_json::to_vec(body).expect("cloaked Messages body is serializable");
    if !count_tokens {
        sign_cch(&mut body_bytes);
    }
    CloakOutcome {
        body: body.clone(),
        body_bytes,
        betas,
        session_id,
        prompt_id,
        client_request_id,
        aliases,
    }
}

pub(crate) fn gzip_body(body: &[u8], min_bytes: usize) -> Option<Vec<u8>> {
    if body.len() < min_bytes {
        return None;
    }
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(body).ok()?;
    let compressed = encoder.finish().ok()?;
    (compressed.len() < body.len()).then_some(compressed)
}

fn conversation_seed(headers: &HeaderMap, body: &Value) -> String {
    if let Some(session) = headers
        .get("x-claude-code-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return session.to_string();
    }
    if let Some(user_id) = body
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .and_then(|value| serde_json::from_str::<Value>(value).ok())
        .and_then(|value| {
            value
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|value| !value.is_empty())
    {
        return user_id;
    }
    let text = first_user_text(body);
    if !text.is_empty() {
        return format!("text:{}", hex::encode(Sha256::digest(text.as_bytes())));
    }
    "default".to_string()
}

fn first_user_message_index(body: &Value) -> Option<usize> {
    body.get("messages")?
        .as_array()?
        .iter()
        .position(|message| message.get("role").and_then(Value::as_str) == Some("user"))
}

fn first_user_text(body: &Value) -> String {
    let Some(index) = first_user_message_index(body) else {
        return String::new();
    };
    let content = &body["messages"][index]["content"];
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .and_then(|blocks| {
            blocks.iter().find_map(|block| {
                let text = block.get("text").and_then(Value::as_str)?;
                (block.get("type").and_then(Value::as_str) == Some("text")
                    && !is_current_date_reminder(text)
                    && !is_context_reminder(text))
                .then(|| text.to_string())
            })
        })
        .unwrap_or_default()
}

fn collect_caller_system_blocks(body: &Value) -> Vec<SystemBlock> {
    let Some(system) = body.get("system") else {
        return Vec::new();
    };
    let mut blocks = Vec::new();
    if let Some(text) = system.as_str() {
        if !text.trim().is_empty() && !is_claude_attribution(text) {
            blocks.push(SystemBlock {
                text: text.to_string(),
                cache_control: None,
            });
        }
    } else if let Some(parts) = system.as_array() {
        for part in parts {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if text.trim().is_empty() || is_claude_attribution(text) {
                continue;
            }
            blocks.push(SystemBlock {
                text: text.to_string(),
                cache_control: part
                    .get("cache_control")
                    .filter(|value| is_valid_cache_control(value))
                    .cloned(),
            });
        }
    }
    blocks
}

fn is_claude_attribution(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with(BILLING_PREFIX)
        || trimmed == "You are Claude Code, Anthropic's official CLI for Claude."
        || trimmed
            == "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."
        || trimmed == "You are a Claude agent, built on Anthropic's Claude Agent SDK."
}

fn is_legacy_model(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("claude-2")
        || model.starts_with("claude-3")
        || model.starts_with("claude-instant")
        || model.contains("claude-sonnet-3")
}

fn relocate_caller_system(body: &mut Value, blocks: &[SystemBlock], cache_control: Option<&Value>) {
    let Some(first_user) = first_user_message_index(body) else {
        return;
    };
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if is_legacy_model(&model) {
        let reminders: Vec<SystemBlock> = blocks
            .iter()
            .map(|block| SystemBlock {
                text: format!(
                    "<system-reminder>\n{}\n</system-reminder>",
                    block.text.trim_end_matches('\n')
                ),
                cache_control: block.cache_control.clone(),
            })
            .collect();
        prepend_to_first_user(body, first_user, &reminders, cache_control);
        return;
    }
    let messages = body["messages"]
        .as_array_mut()
        .expect("validated messages array");
    let mut insert_at = first_user + 1;
    while insert_at < messages.len() {
        let message = &messages[insert_at];
        let role = message.get("role").and_then(Value::as_str);
        let directive = role == Some("system")
            && message.get("output_config").is_some()
            && message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty);
        if role != Some("user") && !directive {
            break;
        }
        insert_at += 1;
    }
    let existing: HashSet<String> = messages
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
        .flat_map(message_system_texts)
        .collect();
    let new_messages: Vec<Value> = blocks
        .iter()
        .filter(|block| !existing.contains(&block.text))
        .map(|block| {
            json!({
                "role": "system",
                "content": [text_block(&block.text, block.cache_control.as_ref().or(cache_control))]
            })
        })
        .collect();
    for (offset, message) in new_messages.into_iter().enumerate() {
        messages.insert(insert_at + offset, message);
    }
}

fn message_system_texts(message: &Value) -> Vec<String> {
    let Some(content) = message.get("content") else {
        return Vec::new();
    };
    if let Some(text) = content.as_str() {
        return vec![text.to_string()];
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn prepend_to_first_user(
    body: &mut Value,
    first_user: usize,
    blocks: &[SystemBlock],
    cache_control: Option<&Value>,
) {
    let content = &mut body["messages"][first_user]["content"];
    let mut new_blocks: Vec<Value> = blocks
        .iter()
        .map(|block| text_block(&block.text, block.cache_control.as_ref().or(cache_control)))
        .collect();
    match content {
        Value::String(text) => {
            let user_block = text_block(text, cache_control);
            new_blocks.push(user_block);
            *content = Value::Array(new_blocks);
        }
        Value::Array(existing) => {
            let insert_at = existing
                .iter()
                .take_while(|block| {
                    block.get("type").and_then(Value::as_str) == Some("tool_result")
                })
                .count();
            for (offset, block) in new_blocks.into_iter().enumerate() {
                existing.insert(insert_at + offset, block);
            }
        }
        _ => {}
    }
}

fn inject_current_date(body: &mut Value, date: &str, cache_control: Option<&Value>) {
    let Some(first_user) = first_user_message_index(body) else {
        return;
    };
    let date_text = current_date_reminder(date);
    let date_block = text_block(&date_text, None);
    let content = &mut body["messages"][first_user]["content"];
    match content {
        Value::String(text) => {
            let user_block = if text.trim().is_empty() {
                text_block(text, None)
            } else {
                text_block(text, cache_control)
            };
            *content = Value::Array(vec![date_block, user_block]);
        }
        Value::Array(blocks) => {
            blocks.retain(|block| {
                !block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(is_current_date_reminder)
            });
            let mut actual_text_cached = false;
            for block in blocks.iter_mut() {
                if block.get("type").and_then(Value::as_str) != Some("text") {
                    continue;
                }
                let Some(text) = block.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if !actual_text_cached && !is_context_reminder(text) && !text.trim().is_empty() {
                    if let Some(cache_control) = cache_control
                        && !block
                            .get("cache_control")
                            .is_some_and(is_valid_cache_control)
                    {
                        block["cache_control"] = cache_control.clone();
                    }
                    actual_text_cached = true;
                }
            }
            let insert_at = blocks
                .iter()
                .take_while(|block| {
                    block.get("type").and_then(Value::as_str) == Some("tool_result")
                })
                .count();
            blocks.insert(insert_at, date_block);
        }
        _ => {}
    }
}

fn inject_context_management(body: &mut Value) {
    if body.get("context_management").is_some() {
        return;
    }
    if !matches!(
        body.pointer("/thinking/type").and_then(Value::as_str),
        Some("enabled" | "adaptive")
    ) {
        return;
    }
    if let Ok(value) = serde_json::from_str::<Value>(CONTEXT_MANAGEMENT) {
        body["context_management"] = value;
    }
}

fn apply_thinking_display(body: &mut Value) {
    if body.pointer("/thinking/display").is_some() {
        return;
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !model_uses_progress_display(&model) {
        return;
    }
    if !matches!(
        body.pointer("/thinking/type").and_then(Value::as_str),
        Some("enabled" | "adaptive")
    ) {
        return;
    }
    body["thinking"]["display"] = Value::String("updates".to_string());
}

fn model_uses_progress_display(model: &str) -> bool {
    let model = model.rsplit('/').next().unwrap_or(model);
    [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-fable-5",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
}

fn ensure_cache_control_breakpoints(body: &mut Value, cache_control: Option<&Value>) {
    let Some(cache_control) = cache_control else {
        return;
    };
    if has_breakpoint(body) || counts(body).iter().sum::<usize>() >= 4 {
        return;
    }
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let Some(last) = messages.last_mut() else {
        return;
    };
    let content = &mut last["content"];
    match content {
        Value::String(text) if !text.trim().is_empty() => {
            let block = text_block(text, Some(cache_control));
            *content = Value::Array(vec![block]);
        }
        Value::Array(blocks) => {
            if let Some(block) = blocks.iter_mut().rev().find(|block| {
                matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("text" | "tool_result" | "tool_use")
                ) && !has_breakpoint(block)
            }) {
                block["cache_control"] = cache_control.clone();
            }
        }
        _ => {}
    }
}

// Only direct Messages breakpoints count. Never descend into tool arguments,
// JSON schemas, tool results or other caller-owned data.
const SECTIONS: [&str; 3] = ["tools", "system", "messages"];

fn has_breakpoint(block: &Value) -> bool {
    block
        .get("cache_control")
        .is_some_and(is_valid_cache_control)
}

fn breakpoints<'a>(body: &'a mut Value, section: &str) -> impl Iterator<Item = &'a mut Value> {
    let items = body.get_mut(section).and_then(Value::as_array_mut);
    let messages = section == "messages";
    items
        .into_iter()
        .flatten()
        .flat_map(move |item| {
            if messages {
                item.get_mut("content")
                    .and_then(Value::as_array_mut)
                    .map(Vec::as_mut_slice)
                    .unwrap_or_default()
            } else {
                std::slice::from_mut(item)
            }
        })
        .filter(|block| has_breakpoint(block))
}

fn counts(body: &mut Value) -> [usize; 3] {
    SECTIONS.map(|section| breakpoints(body, section).count())
}

fn normalize_breakpoints(body: &mut Value) {
    let automatic = has_breakpoint(body);
    let sizes = counts(body);
    let mut excess = (sizes.iter().sum::<usize>() + usize::from(automatic)).saturating_sub(4);
    let mut short = false;
    // Keep the end of the tools and system prefixes, then recent messages.
    // The wire order is independent of JSON object insertion order.
    for (section, size) in SECTIONS.into_iter().zip(sizes) {
        let skip = excess.min(size.saturating_sub(1));
        excess -= skip;
        for (index, block) in breakpoints(body, section).enumerate() {
            if index < skip {
                if let Some(object) = block.as_object_mut() {
                    object.remove("cache_control");
                }
                continue;
            }
            shorten_after_short(&mut block["cache_control"], &mut short);
        }
    }
    if automatic {
        shorten_after_short(&mut body["cache_control"], &mut short);
    }
}

fn shorten_after_short(control: &mut Value, short: &mut bool) {
    if control["ttl"] != "1h" {
        *short = true;
    } else if *short {
        control["ttl"] = json!("5m");
    }
}

// Only a contiguous prefix of the *surviving* breakpoints may be global.
// In particular, an injected organization-scoped identity ends that prefix.
fn normalize_cache_control_scope(body: &mut Value) {
    let mut global_prefix = true;
    let mut normalize = |block: &mut Value| {
        let control = &mut block["cache_control"];
        if control["scope"] != "global" {
            global_prefix = false;
        } else if !global_prefix && let Some(object) = control.as_object_mut() {
            object.remove("scope");
        }
    };
    for section in SECTIONS {
        breakpoints(body, section).for_each(&mut normalize);
    }
    if has_breakpoint(body) {
        normalize(body);
    }
}

fn is_valid_cache_control(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|object| object.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| !kind.trim().is_empty())
}

fn cache_control_value(ttl: Option<&'static str>) -> Option<Value> {
    ttl.map(|ttl| json!({"type": "ephemeral", "ttl": ttl}))
        .or_else(|| Some(json!({"type": "ephemeral"})))
}

fn text_block(text: &str, cache_control: Option<&Value>) -> Value {
    let mut block = json!({"type": "text", "text": text});
    if let Some(cache_control) = cache_control {
        block["cache_control"] = cache_control.clone();
    }
    block
}

fn current_date_reminder(date: &str) -> String {
    format!(
        "{CURRENT_DATE_PREFIX}{date}.\n\n      IMPORTANT: this context may or may not be relevant to your tasks. You should not respond to this context unless it is highly relevant to your task.\n</system-reminder>\n\n"
    )
}

fn is_current_date_reminder(text: &str) -> bool {
    text.starts_with(CURRENT_DATE_PREFIX)
}

fn is_context_reminder(text: &str) -> bool {
    text.starts_with("<system-reminder>") && text.contains("</system-reminder>")
}

fn pinned_date(profile: &ClientProfile, session_id: &str, now_ms: u64) -> String {
    let key = format!("{}\0{session_id}", profile.account_key());
    let today = utc_date(now_ms);
    let mut pins = crate::poison::mutex(&DATE_PINS);
    pins.retain(|_, (_, pinned_at)| now_ms.saturating_sub(*pinned_at) < DATE_PIN_RETENTION_MS);
    pins.entry(key)
        .or_insert_with(|| (today.clone(), now_ms))
        .0
        .clone()
}

fn utc_date(now_ms: u64) -> String {
    let millis = i64::try_from(now_ms).unwrap_or(i64::MAX);
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(millis)
        .map(|time| time.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "2026-01-01".to_string())
}

fn billing_header(
    version: &str,
    message_text: &str,
    prompt_id: &str,
    count_tokens: bool,
    probe_or_helper: bool,
) -> String {
    let build_hash = compute_fingerprint(message_text, version);
    let mut billing =
        format!("{BILLING_PREFIX} cc_version={version}.{build_hash}; cc_entrypoint=cli;");
    if !count_tokens {
        billing.push_str(" cch=00000;");
    }
    if !probe_or_helper {
        billing.push_str(&format!(
            " cc_turn_origin=human; cc_prompt_id={prompt_id}; cc_prompt_index=0; cc_turn_index=1;"
        ));
    }
    billing
}

fn compute_fingerprint(message_text: &str, version: &str) -> String {
    let units: Vec<u16> = message_text.encode_utf16().collect();
    let mut sampled = ['0' as u16; 3];
    for (index, position) in [4_usize, 7, 20].into_iter().enumerate() {
        if let Some(unit) = units.get(position) {
            sampled[index] = *unit;
        }
    }
    let sampled: String = char::decode_utf16(sampled)
        .map(|unit| unit.unwrap_or('\u{FFFD}'))
        .collect();
    let input = format!("{FINGERPRINT_SALT}{sampled}{version}");
    let digest = Sha256::digest(input.as_bytes());
    hex::encode(&digest[..2])[..3].to_string()
}

fn build_betas(
    body: &Value,
    incoming_headers: &HeaderMap,
    profile: &ClientProfile,
    count_tokens: bool,
    oauth: bool,
) -> Vec<String> {
    let requested: Vec<String> = incoming_headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|flag| !flag.is_empty())
        .map(str::to_owned)
        .collect();
    let requested_set: HashSet<&str> = requested.iter().map(String::as_str).collect();
    let mut betas = Vec::new();
    let mut push = |beta: &str| {
        if !beta.is_empty() && !betas.iter().any(|existing: &String| existing == beta) {
            betas.push(beta.to_string());
        }
    };
    if count_tokens {
        push("claude-code-20250219");
        if oauth {
            push("oauth-2025-04-20");
        }
        push("interleaved-thinking-2025-05-14");
        push("context-management-2025-06-27");
        push("token-counting-2024-11-01");
        for beta in &requested {
            push(beta);
        }
        return betas;
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let probe_or_helper = is_probe_or_helper(body);
    let subagent = is_subagent(body, incoming_headers);
    let thinking_type = body
        .pointer("/thinking/type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let thinking_active = matches!(thinking_type, "enabled" | "adaptive");
    let display_set = body
        .pointer("/thinking/display")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let requested_has = |flag: &str| requested_set.contains(flag);

    push("claude-code-20250219");
    if oauth {
        push("oauth-2025-04-20");
    }
    if requested_has("context-1m-2025-08-07") || model.contains("[1m]") {
        push("context-1m-2025-08-07");
    }
    push("interleaved-thinking-2025-05-14");
    if !display_set {
        push("redact-thinking-2026-02-12");
    }
    push("context-management-2025-06-27");
    push("prompt-caching-scope-2026-01-05");
    if !model.starts_with("claude-sonnet-5") {
        push("mid-conversation-tool-changes-2026-07-01");
    }
    if body_has_advisor_tool(body) {
        push("advisor-tool-2026-03-01");
    }
    if !probe_or_helper {
        push("tool-provenance-2026-10-26");
    }
    push("thinking-token-count-2026-05-13");
    if body_uses_advanced_tool_use(body) {
        push("advanced-tool-use-2025-11-20");
    }
    if !probe_or_helper && thinking_type != "disabled" && model_supports_effort(&model) {
        push("effort-2025-11-24");
    }
    if body.get("safeguards").is_some() {
        push("dangerous-tool-use-2026-09-03");
    }
    if body.get("fallbacks").is_some() {
        push("server-side-fallback-2026-06-01");
    }
    if body.get("fallback_credit_token").is_some() || (oauth && body.get("fallbacks").is_some()) {
        push("fallback-credit-2026-06-01");
    }
    if requested_has("structured-outputs-2025-12-15")
        || body
            .pointer("/output_config/format")
            .is_some_and(Value::is_object)
    {
        push("structured-outputs-2025-12-15");
    }
    if body.pointer("/thinking/block_binding").is_some()
        || (!probe_or_helper && model_uses_progress_display(&model) && thinking_type != "disabled")
    {
        push("thinking-binding-controls-2026-08-01");
    }
    if thinking_active
        && body.pointer("/thinking/display").and_then(Value::as_str) == Some("updates")
    {
        push("thinking-display-updates-2026-08-18");
    }
    if body.get("speed").and_then(Value::as_str) == Some("fast") {
        push("fast-mode-2026-02-01");
    }
    if oauth && !probe_or_helper && (!subagent || body_has_1h_ttl(body)) {
        push("extended-cache-ttl-2025-04-11");
    }
    if body.to_string().contains("evict_on_complete") {
        push("prompt-caching-evict-2026-05-12");
    }
    if body.get("diagnostics").is_some_and(Value::is_object) {
        push("cache-diagnosis-2026-04-07");
    }
    if body.get("thread").is_some_and(Value::is_object) {
        push("message-threads-2026-08-12");
    }
    for beta in &requested {
        if !CLAUDE_BETA_ORDER.contains(&beta.as_str()) {
            push(beta);
        }
    }
    let _ = profile;
    betas
}

fn body_has_1h_ttl(body: &Value) -> bool {
    fn scan(value: &Value) -> bool {
        match value {
            Value::Object(object) => {
                object
                    .get("cache_control")
                    .and_then(|cc| cc.get("ttl"))
                    .and_then(Value::as_str)
                    == Some("1h")
                    || object.values().any(scan)
            }
            Value::Array(items) => items.iter().any(scan),
            _ => false,
        }
    }
    scan(body)
}

fn body_has_advisor_tool(body: &Value) -> bool {
    body.get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.starts_with("advisor_"))
            })
        })
}

fn body_uses_advanced_tool_use(body: &Value) -> bool {
    body.get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.starts_with("tool_search_tool_"))
                    || tool.get("defer_loading").is_some()
                    || tool.get("input_examples").is_some()
                    || tool.get("allowed_callers").is_some()
            })
        })
}

fn model_supports_effort(model: &str) -> bool {
    let model = model.rsplit('/').next().unwrap_or(model);
    !model.contains("haiku") || model.starts_with("claude-haiku-5")
}

fn is_probe_or_helper(body: &Value) -> bool {
    let max_tokens = body.get("max_tokens").and_then(Value::as_u64);
    let tools_empty = body
        .get("tools")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    if max_tokens != Some(1) || !tools_empty {
        return false;
    }
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return true;
    };
    if messages.is_empty() {
        return true;
    }
    if messages.len() != 1 || messages[0].get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match messages[0].get("content") {
        Some(Value::String(text)) => matches!(text.trim(), "quota" | "test" | "." | "probe"),
        Some(Value::Array(blocks)) => {
            let mut non_reminder = 0;
            let mut matched = false;
            for block in blocks {
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if text.contains("<system-reminder>") {
                    continue;
                }
                non_reminder += 1;
                if matches!(text, "quota" | "test" | "." | "probe")
                    || (text == "Hi" && block.get("cache_control").is_some())
                {
                    matched = true;
                }
            }
            non_reminder == 1 && matched
        }
        _ => false,
    }
}

fn is_subagent(body: &Value, headers: &HeaderMap) -> bool {
    headers.contains_key("x-claude-code-agent-id")
        || headers.contains_key("x-claude-code-parent-agent-id")
        || body
            .pointer("/metadata/user_id")
            .and_then(Value::as_str)
            .is_some_and(|value| value.contains("parent_session_id"))
        || body
            .get("system")
            .is_some_and(|system| system.to_string().contains("cc_is_subagent=true"))
}

fn sign_cch(body: &mut [u8]) {
    let Some(offset) = find_cch_digits(body) else {
        return;
    };
    body[offset..offset + 5].copy_from_slice(b"00000");
    let normalized = normalize_cch_input(body);
    let hash = xxhash64(&normalized, CCH_SEED);
    let cch = format!("{:05x}", hash & 0xF_FFFF);
    body[offset..offset + 5].copy_from_slice(cch.as_bytes());
}

fn find_cch_digits(body: &[u8]) -> Option<usize> {
    let needle = b"cch=";
    let mut search_from = 0;
    while let Some(relative) = find_subslice(&body[search_from..], needle) {
        let prefix = search_from + relative;
        let digits = prefix + needle.len();
        let end = digits + 5;
        if end < body.len()
            && body[end] == b';'
            && body[digits..end]
                .iter()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Some(digits);
        }
        search_from = digits;
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

struct CchMember {
    start: usize,
    end: usize,
    comma_before: Option<usize>,
    comma_after: Option<usize>,
    excluded: bool,
}

struct CchScanner<'a> {
    body: &'a [u8],
    pos: usize,
    edits: Vec<(usize, usize)>,
}

impl<'a> CchScanner<'a> {
    fn new(body: &'a [u8]) -> Self {
        Self {
            body,
            pos: 0,
            edits: Vec::new(),
        }
    }

    fn parse_value(&mut self, collect: bool) -> Result<(), ()> {
        self.skip_whitespace();
        match self.body.get(self.pos) {
            Some(b'{') => self.parse_object(collect),
            Some(b'[') => self.parse_array(collect),
            Some(b'"') => self.parse_string().map(|_| ()),
            Some(_) => {
                let start = self.pos;
                while let Some(byte) = self.body.get(self.pos) {
                    if matches!(byte, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                        break;
                    }
                    self.pos += 1;
                }
                (self.pos > start).then_some(()).ok_or(())
            }
            None => Err(()),
        }
    }

    fn parse_object(&mut self, collect: bool) -> Result<(), ()> {
        self.pos += 1;
        self.skip_whitespace();
        if self.consume(b'}') {
            return Ok(());
        }
        let mut members = Vec::new();
        let mut comma_before = None;
        loop {
            self.skip_whitespace();
            let member_start = self.pos;
            let (key_start, key_end) = self.parse_string()?;
            let key =
                serde_json::from_slice::<String>(&self.body[key_start..key_end]).map_err(|_| ())?;
            self.skip_whitespace();
            if !self.consume(b':') {
                return Err(());
            }
            self.skip_whitespace();
            let excluded = collect
                && matches!(
                    key.as_str(),
                    "max_tokens" | "fallbacks" | "fallback_credit_token"
                );
            if collect && key == "model" && self.body.get(self.pos) == Some(&b'"') {
                let (value_start, value_end) = self.parse_string()?;
                self.add_edit(value_start + 1, value_end - 1);
            } else {
                self.parse_value(collect && !excluded)?;
            }
            let member_end = self.pos;
            self.skip_whitespace();
            let comma_after = if self.consume(b',') {
                Some(self.pos - 1)
            } else {
                None
            };
            members.push(CchMember {
                start: member_start,
                end: member_end,
                comma_before,
                comma_after,
                excluded,
            });
            if let Some(comma) = comma_after {
                comma_before = Some(comma);
                continue;
            }
            if !self.consume(b'}') {
                return Err(());
            }
            break;
        }
        if collect {
            self.add_excluded_member_edits(&members);
        }
        Ok(())
    }

    fn parse_array(&mut self, collect: bool) -> Result<(), ()> {
        self.pos += 1;
        self.skip_whitespace();
        if self.consume(b']') {
            return Ok(());
        }
        loop {
            self.parse_value(collect)?;
            self.skip_whitespace();
            if self.consume(b',') {
                continue;
            }
            if !self.consume(b']') {
                return Err(());
            }
            return Ok(());
        }
    }

    fn parse_string(&mut self) -> Result<(usize, usize), ()> {
        if self.body.get(self.pos) != Some(&b'"') {
            return Err(());
        }
        let start = self.pos;
        self.pos += 1;
        while let Some(byte) = self.body.get(self.pos) {
            match byte {
                b'\\' => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    return Ok((start, self.pos));
                }
                _ => self.pos += 1,
            }
        }
        Err(())
    }

    fn add_excluded_member_edits(&mut self, members: &[CchMember]) {
        let mut start = 0;
        while start < members.len() {
            if !members[start].excluded {
                start += 1;
                continue;
            }
            let mut end = start;
            while end + 1 < members.len() && members[end + 1].excluded {
                end += 1;
            }
            if end + 1 < members.len() {
                if let Some(comma) = members[end].comma_after {
                    self.add_edit(members[start].start, comma + 1);
                }
            } else if start > 0 && end > start {
                self.add_edit(members[start].start, members[end].end);
            } else if start > 0 {
                if let Some(comma) = members[start].comma_before {
                    self.add_edit(comma, members[end].end);
                }
            } else {
                self.add_edit(members[start].start, members[end].end);
            }
            start = end + 1;
        }
    }

    fn add_edit(&mut self, start: usize, end: usize) {
        if start < end {
            self.edits.push((start, end));
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.body.get(self.pos) {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn consume(&mut self, expected: u8) -> bool {
        if self.body.get(self.pos) == Some(&expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

fn normalize_cch_input(body: &[u8]) -> Vec<u8> {
    let mut scanner = CchScanner::new(body);
    if scanner.parse_value(true).is_err() {
        return body.to_vec();
    }
    scanner.skip_whitespace();
    if scanner.pos != body.len() {
        return body.to_vec();
    }
    scanner.edits.sort_by_key(|(start, _)| *start);
    let mut normalized = Vec::with_capacity(body.len());
    let mut last = 0;
    for (start, end) in scanner.edits {
        if start < last || end > body.len() {
            return body.to_vec();
        }
        normalized.extend_from_slice(&body[last..start]);
        last = end;
    }
    normalized.extend_from_slice(&body[last..]);
    normalized
}

fn xxhash64(input: &[u8], seed: u64) -> u64 {
    const PRIME64_1: u64 = 11_400_714_785_074_694_791;
    const PRIME64_2: u64 = 14_029_467_366_897_019_727;
    const PRIME64_3: u64 = 1_609_587_929_392_839_161;
    const PRIME64_4: u64 = 9_650_029_242_287_828_579;
    const PRIME64_5: u64 = 2_870_177_450_012_600_261;

    fn round(mut acc: u64, input: u64) -> u64 {
        acc = acc.wrapping_add(input.wrapping_mul(PRIME64_2));
        acc = acc.rotate_left(31);
        acc.wrapping_mul(PRIME64_1)
    }
    fn merge_round(mut acc: u64, value: u64) -> u64 {
        let value = round(0, value);
        acc ^= value;
        acc.wrapping_mul(PRIME64_1).wrapping_add(PRIME64_4)
    }
    fn read_u64(bytes: &[u8]) -> u64 {
        u64::from_le_bytes(bytes[..8].try_into().expect("8-byte lane"))
    }
    fn read_u32(bytes: &[u8]) -> u32 {
        u32::from_le_bytes(bytes[..4].try_into().expect("4-byte lane"))
    }

    let len = input.len();
    let mut offset = 0;
    let mut hash = if len >= 32 {
        let mut v1 = seed.wrapping_add(PRIME64_1).wrapping_add(PRIME64_2);
        let mut v2 = seed.wrapping_add(PRIME64_2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(PRIME64_1);
        while offset + 32 <= len {
            v1 = round(v1, read_u64(&input[offset..]));
            v2 = round(v2, read_u64(&input[offset + 8..]));
            v3 = round(v3, read_u64(&input[offset + 16..]));
            v4 = round(v4, read_u64(&input[offset + 24..]));
            offset += 32;
        }
        let mut hash = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        hash = merge_round(hash, v1);
        hash = merge_round(hash, v2);
        hash = merge_round(hash, v3);
        merge_round(hash, v4)
    } else {
        seed.wrapping_add(PRIME64_5)
    };
    hash = hash.wrapping_add(len as u64);
    while offset + 8 <= len {
        let lane = round(0, read_u64(&input[offset..]));
        hash ^= lane;
        hash = hash
            .rotate_left(27)
            .wrapping_mul(PRIME64_1)
            .wrapping_add(PRIME64_4);
        offset += 8;
    }
    if offset + 4 <= len {
        hash ^= u64::from(read_u32(&input[offset..])).wrapping_mul(PRIME64_1);
        hash = hash
            .rotate_left(23)
            .wrapping_mul(PRIME64_2)
            .wrapping_add(PRIME64_3);
        offset += 4;
    }
    while offset < len {
        hash ^= u64::from(input[offset]).wrapping_mul(PRIME64_5);
        hash = hash.rotate_left(11).wrapping_mul(PRIME64_1);
        offset += 1;
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(PRIME64_2);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(PRIME64_3);
    hash ^ (hash >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::client_profile::ClientProfile;
    use crate::providers::partner::Provider;

    fn profile() -> ClientProfile {
        ClientProfile::for_partner(
            Provider::Claude,
            "local-account-one",
            CredentialKind::OAuthGrant,
        )
    }

    fn body() -> Value {
        json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 1024,
            "system": "You are a helpful coding assistant.",
            "messages": [{"role": "user", "content": "hello"}],
            "thinking": {"type": "adaptive"}
        })
    }

    #[test]
    fn final_breakpoints_are_bounded_in_wire_order_without_mutating_tool_data() {
        let mark = json!({"type":"ephemeral","ttl":"1h"});
        let mut request = body();
        request["system"] = json!([
            {"type":"text","text":"one"},{"type":"text","text":"two"},
            {"type":"text","text":"three"},{"type":"text","text":"four"}
        ]);
        request["tools"] = json!([{"name":"tool","cache_control":{"type":"ephemeral"},
            "input_schema":{"type":"object","properties":{"cache_control":mark}}}]);
        request["cache_control"] = mark.clone();
        let outcome = apply(
            &mut request,
            &profile(),
            &HeaderMap::new(),
            false,
            1_800_000_000_000,
        );
        let mut sent: Value = serde_json::from_slice(&outcome.body_bytes).unwrap();
        assert_eq!(counts(&mut sent).iter().sum::<usize>(), 3);
        assert_eq!(
            sent["tools"][0]["input_schema"]["properties"]["cache_control"],
            mark
        );
        assert_eq!(sent["cache_control"]["ttl"], "5m");
        for section in SECTIONS {
            assert!(breakpoints(&mut sent, section).all(|b| b["cache_control"]["ttl"] != "1h"));
        }
    }

    #[test]
    fn final_scope_follows_injected_identity_for_generation_and_count_tokens() {
        let global = json!({"type":"ephemeral","ttl":"1h","scope":"global"});
        for count_tokens in [false, true] {
            let mut request = body();
            request["tools"] = json!([{
                "name":"tool","cache_control":{"type":"ephemeral","scope":"global"},
                "input_schema":{"type":"object","properties":{"cache_control":global}}
            }]);
            request["messages"] = json!([{"role":"user","content":[
                {"type":"text","text":"test","cache_control":global}
            ]}]);
            request["cache_control"] = global.clone();
            let outcome = apply(
                &mut request,
                &profile(),
                &HeaderMap::new(),
                count_tokens,
                1_800_000_000_000,
            );
            let mut sent: Value = serde_json::from_slice(&outcome.body_bytes).unwrap();
            let tool = &sent["tools"][0];
            assert_eq!(tool["cache_control"]["scope"], "global");
            assert_eq!(tool["input_schema"]["properties"]["cache_control"], global);
            assert_eq!(counts(&mut sent), [1, 1, 1]);
            for section in ["system", "messages"] {
                for block in breakpoints(&mut sent, section) {
                    assert!(block["cache_control"].get("scope").is_none());
                    assert_eq!(block["cache_control"]["ttl"], "5m");
                }
            }
            assert_eq!(
                sent["cache_control"],
                json!({"type":"ephemeral","ttl":"5m"})
            );
        }
    }

    #[test]
    fn cache_scope_uses_only_retained_breakpoints_in_wire_order() {
        let global = json!({"type":"ephemeral","scope":"global","ttl":"1h"});
        let mut request = json!({
            "cache_control":global,
            "messages":[{"content":[{"cache_control":global,"input":{"cache_control":global}}]}],
            "system":[{"cache_control":global}],
            "tools":[{"cache_control":{"type":"ephemeral"}},{"cache_control":global}]
        });
        normalize_breakpoints(&mut request);
        let retained = request.clone();
        normalize_cache_control_scope(&mut request);
        assert_eq!(request, retained);
        request["system"][0]["cache_control"] = json!({"type":"ephemeral","scope":"organization"});
        normalize_cache_control_scope(&mut request);
        assert_eq!(request["tools"][1]["cache_control"], global);
        let message = &request["messages"][0]["content"][0];
        assert!(message["cache_control"].get("scope").is_none());
        assert_eq!(message["input"]["cache_control"], global);
        assert!(request["cache_control"].get("scope").is_none());
    }

    #[test]
    fn excess_input_markers_keep_latest_blocks_and_valid_long_prefix() {
        let long = json!({"type":"ephemeral","ttl":"1h"});
        let short = json!({"type":"ephemeral"});
        let mut body = json!({
            "tools":[{"cache_control":long},{"cache_control":long}],
            "system":[{"cache_control":short}],
            "messages":[{"content":[
                {"cache_control":short},{"cache_control":long},{"cache_control":short}
            ]}]
        });
        normalize_breakpoints(&mut body);
        assert_eq!(counts(&mut body), [1, 1, 2]);
        assert!(!has_breakpoint(&body["tools"][0]));
        assert_eq!(body["tools"][1]["cache_control"], long);
        assert!(!has_breakpoint(&body["messages"][0]["content"][0]));
        assert_eq!(
            body["messages"][0]["content"][1]["cache_control"]["ttl"],
            "5m"
        );
        let once = body.clone();
        normalize_breakpoints(&mut body);
        assert_eq!(body, once);
    }

    #[test]
    fn cloaks_system_metadata_date_context_and_diagnostics() {
        let profile = profile();
        let mut body = body();
        let outcome = apply(
            &mut body,
            &profile,
            &HeaderMap::new(),
            false,
            1_800_000_000_000,
        );
        let system = outcome.body["system"].as_array().unwrap();
        assert!(
            system[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("x-anthropic-billing-header: cc_version=2.1.353.")
        );
        assert!(system[0]["text"].as_str().unwrap().contains(" cch="));
        assert_eq!(
            system[1]["text"],
            "You are Claude Code, Anthropic's official CLI for Claude."
        );
        assert_eq!(system[1]["cache_control"]["type"], "ephemeral");
        assert_eq!(system[1]["cache_control"]["ttl"], "1h");
        assert_eq!(system.len(), 2, "OAuth caller system prompt is relocated");
        let messages = outcome.body["messages"].as_array().unwrap();
        assert_eq!(messages[1]["role"], "system");
        assert_eq!(
            messages[1]["content"][0]["text"],
            "You are a helpful coding assistant."
        );
        let user_content = messages[0]["content"].as_array().unwrap();
        assert!(
            user_content[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("<system-reminder>\nAs you answer the user's questions")
        );
        assert_eq!(user_content[1]["text"], "hello");
        assert_eq!(user_content[1]["cache_control"]["ttl"], "1h");
        let user_id: Value =
            serde_json::from_str(outcome.body["metadata"]["user_id"].as_str().unwrap()).unwrap();
        assert_eq!(user_id["device_id"], profile.stable_ids().device_id());
        assert_eq!(user_id["account_uuid"], profile.stable_ids().account_uuid());
        assert_eq!(user_id["session_id"], outcome.session_id);
        assert_eq!(user_id["cc_entrypoint"], "cli");
        assert_eq!(
            outcome.body["context_management"]["edits"][0]["type"],
            "clear_thinking_20251015"
        );
        assert_eq!(
            outcome.body["diagnostics"]["previous_message_id"],
            Value::Null
        );
        assert!(outcome.betas.iter().any(|beta| beta == "oauth-2025-04-20"));
        assert!(
            outcome
                .betas
                .iter()
                .any(|beta| beta == "extended-cache-ttl-2025-04-11")
        );
        assert!(
            outcome
                .betas
                .iter()
                .any(|beta| beta == "cache-diagnosis-2026-04-07")
        );
        let signed = String::from_utf8(outcome.body_bytes.clone()).unwrap();
        let cch_start = signed.find("cch=").unwrap() + 4;
        let cch = &signed[cch_start..cch_start + 5];
        assert_ne!(cch, "00000");
        assert!(cch.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn thread_continuation_sets_diagnostics_previous_message_id() {
        let profile = profile();
        let mut body = body();
        body["thread"] = json!({"type": "continue", "previous_message_id": "msg_prev"});
        let outcome = apply(
            &mut body,
            &profile,
            &HeaderMap::new(),
            false,
            1_800_000_000_000,
        );
        assert_eq!(
            outcome.body["diagnostics"]["previous_message_id"],
            "msg_prev"
        );
    }

    #[test]
    fn date_pin_is_stable_for_one_session_and_isolated_by_account() {
        let first = profile();
        let second = ClientProfile::for_partner(
            Provider::Claude,
            "local-account-two",
            CredentialKind::OAuthGrant,
        );
        let mut body_one = body();
        let outcome_one = apply(
            &mut body_one,
            &first,
            &HeaderMap::new(),
            false,
            1_800_000_000_000,
        );
        let mut body_two = body();
        let outcome_two = apply(
            &mut body_two,
            &first,
            &HeaderMap::new(),
            false,
            1_800_086_400_000,
        );
        assert_eq!(outcome_one.session_id, outcome_two.session_id);
        let date_one = outcome_one.body["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        let date_two = outcome_two.body["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(date_one, date_two);
        let mut body_other = body();
        let outcome_other = apply(
            &mut body_other,
            &second,
            &HeaderMap::new(),
            false,
            1_800_000_000_000,
        );
        assert_ne!(outcome_one.session_id, outcome_other.session_id);
    }

    #[test]
    fn gzip_compresses_only_large_bodies() {
        let small = vec![b'x'; 100];
        assert!(gzip_body(&small, 4096).is_none());
        let large = vec![b'x'; 8192];
        let compressed = gzip_body(&large, 4096).unwrap();
        assert!(compressed.len() < large.len());
        let mut decoder = flate2::read::GzDecoder::new(compressed.as_slice());
        let mut decoded = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut decoded).unwrap();
        assert_eq!(decoded, large);
    }

    #[test]
    fn xxhash_matches_reference_vectors() {
        assert_eq!(xxhash64(b"", 0), 0xEF46_DB37_51D8_E999);
        assert_eq!(xxhash64(b"a", 0), 0xD24E_C4F1_A98C_6E5B);
        assert_eq!(xxhash64(b"abc", 0), 0x44BC_2CF5_AD77_0999);
    }
}
