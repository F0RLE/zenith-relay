//! Bounded thought replay for Google AI Ultra Interactions traffic.
//!
//! The native Interactions API requires provider-signed thought steps before
//! tool calls when a client replays history without `previous_interaction_id`.
//! Relay keeps a bounded, process-local cache for authorized conversations.

use crate::conversation::ConversationScope;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

const CACHE_CAPACITY: usize = 512;
const TTL_MS: u64 = 30 * 60 * 1000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_STEPS: usize = 256;
const MAX_GROUP_BYTES: usize = 64 * 1024;
const MAX_INSERT_BYTES: usize = 256 * 1024;
const MAX_REASONING_ITEMS: usize = 64;

#[derive(Clone)]
struct Entry {
    reasoning: Vec<Value>,
    calls: Vec<String>,
    bytes: usize,
    expires_at_ms: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));
    &CACHE
}

fn put(key: String, entry: Entry) {
    let now = crate::unix_time_ms();
    let mut cache = crate::poison::mutex(cache());
    if let Some(prior) = cache.entries.get(&key) {
        if prior.expires_at_ms > now {
            if prior.calls == entry.calls && prior.reasoning == entry.reasoning {
                return;
            }
            // Conflicting completions for the same call identity are ambiguous.
            // Keep a bounded tombstone until expiry instead of guessing.
            cache.entries.insert(
                key,
                Entry {
                    reasoning: Vec::new(),
                    calls: Vec::new(),
                    bytes: 0,
                    expires_at_ms: now.saturating_add(TTL_MS),
                },
            );
            return;
        }
        cache.entries.remove(&key);
        cache.order.retain(|item| item != &key);
    }
    while cache.entries.len() >= CACHE_CAPACITY {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        cache.entries.remove(&oldest);
    }
    cache.order.push_back(key.clone());
    cache.entries.insert(
        key,
        Entry {
            expires_at_ms: now.saturating_add(TTL_MS),
            ..entry
        },
    );
}

fn get(key: &str) -> Option<Entry> {
    let now = crate::unix_time_ms();
    let mut cache = crate::poison::mutex(cache());
    let entry = cache.entries.get(key)?;
    if entry.expires_at_ms <= now {
        cache.entries.remove(key);
        cache.order.retain(|item| item != key);
        return None;
    }
    (!entry.calls.is_empty()).then(|| entry.clone())
}

fn canonical_json(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("null".to_string()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::String(value) => serde_json::to_string(value).ok(),
        Value::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item)?);
            }
            out.push(']');
            Some(out)
        }
        Value::Object(map) => {
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort();
            let mut out = String::from("{");
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).ok()?);
                out.push(':');
                out.push_str(&canonical_json(&map[key])?);
            }
            out.push('}');
            Some(out)
        }
    }
}

fn call_id(item: &Value) -> Option<&str> {
    let id = item.get("call_id").or_else(|| item.get("id"))?.as_str()?;
    (!id.is_empty() && id.len() <= 512 && id.trim() == id).then_some(id)
}

fn call_fingerprint(item: &Value) -> Option<String> {
    if item.get("type")?.as_str()? != "function_call" {
        return None;
    }
    let id = call_id(item)?;
    let name = item.get("name")?.as_str()?;
    if name.trim().is_empty() {
        return None;
    }
    let namespace = match item.get("namespace") {
        None | Some(Value::Null) => "",
        Some(Value::String(value)) => value.as_str(),
        _ => return None,
    };
    let arguments = match item.get("arguments")? {
        Value::String(value) => serde_json::from_str::<Value>(value).ok()?,
        Value::Object(_) => item.get("arguments")?.clone(),
        _ => return None,
    };
    if !arguments.is_object() {
        return None;
    }
    let canonical = canonical_json(&arguments)?;
    let mut digest = Sha256::new();
    for part in [id, name, namespace, canonical.as_str()] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    Some(hex::encode(digest.finalize()))
}

fn has_previous_interaction_id(body: &Value) -> bool {
    ["previous_interaction_id", "previous_response_id"]
        .iter()
        .any(|field| {
            body.get(*field)
                .and_then(Value::as_str)
                .is_some_and(|id| !id.trim().is_empty())
        })
}

fn restore(body: &mut Value, scope: &str) -> bool {
    if has_previous_interaction_id(body) {
        return false;
    }
    let Some(items) = body.get("input").and_then(Value::as_array) else {
        return false;
    };
    if items.is_empty() || items.len() > 4096 {
        return false;
    }
    let mut types = Vec::with_capacity(items.len());
    let mut segments = Vec::with_capacity(items.len());
    let mut calls = HashMap::<String, usize>::new();
    let mut results = HashMap::<String, i64>::new();
    let mut segment = 0_usize;
    for (index, item) in items.iter().enumerate() {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        types.push(kind);
        match kind {
            "function_call" => {
                if let Some(id) = call_id(item) {
                    *calls.entry(id.to_owned()).or_default() += 1;
                }
            }
            "function_result" | "function_call_output" => {
                if let Some(id) = call_id(item) {
                    if item.get("call_id").is_none() || results.contains_key(id) {
                        results.insert(id.to_owned(), -1);
                    } else {
                        results.insert(id.to_owned(), index as i64);
                    }
                }
            }
            "reasoning" | "thought" => {}
            _ => segment += 1,
        }
        segments.push(segment);
    }
    let mut updated = Vec::with_capacity(items.len());
    let mut inserted_bytes = 0_usize;
    let mut copied = 0_usize;
    let mut index = 0_usize;
    while index < items.len() {
        let item = &items[index];
        if types[index] != "function_call"
            || (index > 0 && matches!(types[index - 1], "reasoning" | "thought"))
        {
            index += 1;
            continue;
        }
        let Some(fingerprint) = call_fingerprint(item) else {
            index += 1;
            continue;
        };
        let Some(entry) = get(&format!("{scope}:{fingerprint}")) else {
            index += 1;
            continue;
        };
        if index + entry.calls.len() > items.len() {
            index += 1;
            continue;
        }
        let mut matches = true;
        for (offset, expected) in entry.calls.iter().enumerate() {
            let call_index = index + offset;
            let call = &items[call_index];
            let Some(id) = call_id(call) else {
                matches = false;
                break;
            };
            let Some(result_index) = results.get(id).copied() else {
                matches = false;
                break;
            };
            if call_fingerprint(call).as_deref() != Some(expected)
                || calls.get(id).copied() != Some(1)
                || result_index <= call_index as i64
                || segments[result_index as usize] != segments[call_index]
                || items[result_index as usize]
                    .get("name")
                    .is_some_and(|name| name != &call["name"])
            {
                matches = false;
                break;
            }
        }
        if !matches {
            index += 1;
            continue;
        }
        if entry.bytes > MAX_INSERT_BYTES.saturating_sub(inserted_bytes) {
            return false;
        }
        updated.extend(items[copied..index].iter().cloned());
        updated.extend(entry.reasoning.iter().cloned());
        inserted_bytes += entry.bytes;
        copied = index;
        index += entry.calls.len();
    }
    if updated.is_empty() {
        return false;
    }
    updated.extend(items[copied..].iter().cloned());
    if let Some(object) = body.as_object_mut() {
        object.insert("input".to_string(), Value::Array(updated));
        true
    } else {
        false
    }
}

#[derive(Default)]
struct StepBuilder {
    index: u64,
    kind: String,
    id: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    namespace: Option<String>,
    arguments: Option<Value>,
    signature: Option<String>,
    summary: Vec<Value>,
}

impl StepBuilder {
    fn finish(self) -> Option<Value> {
        let mut object = serde_json::Map::new();
        object.insert("type".to_string(), Value::String(self.kind.clone()));
        if let Some(id) = self.id {
            object.insert("id".to_string(), Value::String(id));
        }
        if let Some(call_id) = self.call_id {
            object.insert("call_id".to_string(), Value::String(call_id));
        }
        if let Some(name) = self.name {
            object.insert("name".to_string(), Value::String(name));
        }
        if let Some(namespace) = self.namespace {
            object.insert("namespace".to_string(), Value::String(namespace));
        }
        if let Some(arguments) = self.arguments {
            object.insert("arguments".to_string(), arguments);
        }
        if let Some(signature) = self.signature {
            object.insert("signature".to_string(), Value::String(signature));
        }
        if !self.summary.is_empty() {
            object.insert("summary".to_string(), Value::Array(self.summary));
        }
        if self.kind.is_empty() {
            None
        } else {
            Some(Value::Object(object))
        }
    }
}

#[derive(Default)]
struct Observation {
    native_calls: HashSet<String>,
    builders: HashMap<u64, StepBuilder>,
    interaction_steps: Vec<Value>,
    success: bool,
}

impl Observation {
    fn remember_call(&mut self, step: &Value) {
        if step.get("type").and_then(Value::as_str) != Some("function_call") {
            return;
        }
        for field in ["id", "call_id"] {
            if let Some(id) = step.get(field).and_then(Value::as_str)
                && !id.is_empty()
                && id.len() <= 512
                && id.trim() == id
            {
                self.native_calls.insert(id.to_owned());
            }
        }
    }

    fn observe_step_event(&mut self, event_type: &str, root: &Value) {
        let index = root
            .get("index")
            .and_then(Value::as_u64)
            .or_else(|| {
                root.get("step")
                    .and_then(|step| step.get("index"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0);
        match event_type {
            "step.start" => {
                let Some(step) = root.get("step").filter(|step| step.is_object()) else {
                    return;
                };
                self.remember_call(step);
                let builder = self.builders.entry(index).or_default();
                builder.index = index;
                builder.kind = step
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                for (field, target) in [
                    ("id", &mut builder.id),
                    ("call_id", &mut builder.call_id),
                    ("name", &mut builder.name),
                    ("namespace", &mut builder.namespace),
                    ("signature", &mut builder.signature),
                ] {
                    if let Some(value) = step.get(field).and_then(Value::as_str) {
                        *target = Some(value.to_owned());
                    }
                }
                if let Some(arguments) = step.get("arguments") {
                    builder.arguments = Some(arguments.clone());
                }
                if let Some(summary) = step.get("summary").and_then(Value::as_array) {
                    builder.summary = summary.clone();
                }
            }
            "step.delta" => {
                let Some(delta) = root.get("delta").filter(|delta| delta.is_object()) else {
                    return;
                };
                let builder = self.builders.entry(index).or_default();
                builder.index = index;
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "arguments_delta" => {
                        if let Some(chunk) = delta.get("arguments").and_then(Value::as_str) {
                            let mut combined = match builder.arguments.take() {
                                Some(Value::String(existing)) => existing,
                                Some(Value::Object(_)) => String::new(),
                                _ => String::new(),
                            };
                            combined.push_str(chunk);
                            builder.arguments = Some(Value::String(combined));
                        }
                    }
                    "thought_signature" => {
                        if let Some(signature) = delta.get("signature").and_then(Value::as_str) {
                            builder.signature = Some(signature.to_owned());
                        }
                    }
                    "thought_summary" => {
                        if let Some(content) =
                            delta.get("content").filter(|value| value.is_object())
                        {
                            builder.summary.push(content.clone());
                        }
                    }
                    _ => {}
                }
            }
            "step.stop" => {}
            _ => {}
        }
    }

    fn observe_interaction(&mut self, root: &Value) {
        let interaction = root
            .get("interaction")
            .filter(|value| value.is_object())
            .unwrap_or(root);
        let status = interaction.get("status").and_then(Value::as_str);
        let success = matches!(status, Some("completed" | "requires_action"))
            && root.get("error").is_none_or(Value::is_null)
            && interaction.get("error").is_none_or(Value::is_null);
        if !success {
            self.success = false;
            return;
        }
        self.success = true;
        if let Some(steps) = interaction.get("steps").and_then(Value::as_array) {
            if !steps.is_empty() {
                self.interaction_steps = steps.clone();
            }
            for step in steps {
                self.remember_call(step);
            }
        }
    }

    fn finish(self, scope: &str) {
        if !self.success {
            return;
        }
        let steps = if self.interaction_steps.is_empty() {
            let mut builders = self.builders.into_values().collect::<Vec<_>>();
            builders.sort_by_key(|builder| builder.index);
            builders
                .into_iter()
                .filter_map(StepBuilder::finish)
                .collect::<Vec<_>>()
        } else {
            self.interaction_steps
        };
        if steps.is_empty() || steps.len() > MAX_STEPS {
            return;
        }
        let mut counts = HashMap::<String, usize>::new();
        for step in &steps {
            if step.get("type").and_then(Value::as_str) == Some("function_call")
                && let Some(id) = call_id(step)
            {
                *counts.entry(id.to_owned()).or_default() += 1;
            }
        }
        let mut index = 0_usize;
        while index < steps.len() {
            if steps[index].get("type").and_then(Value::as_str) != Some("thought") {
                index += 1;
                continue;
            }
            let mut reasoning = Vec::new();
            let mut bytes = 0_usize;
            let mut valid = true;
            while index < steps.len()
                && steps[index].get("type").and_then(Value::as_str) == Some("thought")
            {
                let step = &steps[index];
                index += 1;
                let Some(signature) = step
                    .get("signature")
                    .and_then(Value::as_str)
                    .filter(|signature| !signature.is_empty())
                else {
                    continue;
                };
                if signature.len() > MAX_GROUP_BYTES {
                    valid = false;
                    continue;
                }
                let size = serde_json::to_vec(step)
                    .map(|bytes| bytes.len())
                    .unwrap_or(usize::MAX);
                if size > MAX_GROUP_BYTES.saturating_sub(bytes)
                    || reasoning.len() >= MAX_REASONING_ITEMS
                {
                    valid = false;
                    continue;
                }
                bytes += size;
                reasoning.push(step.clone());
            }
            let mut calls = Vec::new();
            while index < steps.len()
                && steps[index].get("type").and_then(Value::as_str) == Some("function_call")
            {
                let step = &steps[index];
                index += 1;
                let Some(id) = call_id(step) else {
                    valid = false;
                    continue;
                };
                let Some(fingerprint) = call_fingerprint(step) else {
                    valid = false;
                    continue;
                };
                if !self.native_calls.contains(id) || counts.get(id).copied() != Some(1) {
                    valid = false;
                    continue;
                }
                calls.push(fingerprint);
            }
            if valid && !reasoning.is_empty() && !calls.is_empty() {
                put(
                    format!("{scope}:{}", calls[0]),
                    Entry {
                        reasoning,
                        calls,
                        bytes,
                        expires_at_ms: 0,
                    },
                );
            }
        }
    }
}

fn observe_payload(payload: &[u8], content_type: &str, scope: &str) {
    let payload = payload.strip_prefix(b"\xef\xbb\xbf").unwrap_or(payload);
    let trimmed = payload.trim_ascii();
    if trimmed.is_empty() {
        return;
    }
    let mut observation = Observation::default();
    if content_type
        .to_ascii_lowercase()
        .contains("text/event-stream")
        || trimmed.starts_with(b"data:")
        || trimmed.starts_with(b"event:")
    {
        let text = String::from_utf8_lossy(trimmed);
        let mut data_lines = Vec::new();
        let dispatch = |lines: &mut Vec<String>, observation: &mut Observation| {
            if lines.is_empty() {
                return;
            }
            let data = lines.join("\n");
            lines.clear();
            let Ok(root) = serde_json::from_str::<Value>(&data) else {
                return;
            };
            if !root.is_object() {
                return;
            }
            let event_type = root
                .get("event_type")
                .or_else(|| root.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match event_type {
                "step.start" | "step.delta" | "step.stop" => {
                    observation.observe_step_event(event_type, &root);
                }
                "interaction.completed" | "interaction.complete" | "interaction" | "" => {
                    observation.observe_interaction(&root);
                }
                _ => {}
            }
        };
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                dispatch(&mut data_lines, &mut observation);
            } else if let Some(data) = line.strip_prefix("data:") {
                data_lines.push(data.trim_start().to_owned());
            }
        }
        dispatch(&mut data_lines, &mut observation);
    } else {
        let Ok(root) = serde_json::from_slice::<Value>(trimmed) else {
            return;
        };
        if !root.is_object() {
            return;
        }
        observation.observe_interaction(&root);
        if observation.success
            && observation.interaction_steps.is_empty()
            && let Some(steps) = root.get("steps").and_then(Value::as_array)
        {
            observation.interaction_steps = steps.clone();
            for step in steps {
                observation.remember_call(step);
            }
        }
    }
    observation.finish(scope);
}

pub(crate) struct ReplayDecoder {
    scope: String,
    restored: bool,
    content_type: String,
    pending: Vec<u8>,
    overflow: bool,
}

impl ReplayDecoder {
    fn new(scope: String) -> Self {
        Self {
            scope,
            restored: false,
            content_type: String::new(),
            pending: Vec::new(),
            overflow: false,
        }
    }

    fn observe(&mut self, chunk: &[u8]) {
        if self.overflow {
            return;
        }
        if self.pending.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            self.overflow = true;
            self.pending.clear();
            return;
        }
        self.pending.extend_from_slice(chunk);
    }

    fn finish(&mut self) {
        if self.overflow || self.pending.is_empty() {
            return;
        }
        let payload = std::mem::take(&mut self.pending);
        observe_payload(&payload, &self.content_type, &self.scope);
    }

    pub(crate) fn response(mut self, mut upstream: reqwest::Response) -> reqwest::Response {
        let status = upstream.status();
        if !status.is_success() {
            return upstream;
        }
        self.content_type = upstream
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let url = upstream.url().clone();
        let version = upstream.version();
        let headers = upstream.headers().clone();
        if self.restored
            && let Some(observed) = upstream
                .extensions_mut()
                .get_mut::<crate::usage::RequestPayloadDiagnostics>()
        {
            observed.restored_history = Some(true);
        }
        let extensions = std::mem::take(upstream.extensions_mut());
        let stream = futures_util::stream::try_unfold(
            (upstream, self, false),
            |(mut upstream, mut decoder, done)| async move {
                if done {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(None);
                }
                match upstream.chunk().await {
                    Ok(Some(chunk)) => {
                        decoder.observe(&chunk);
                        Ok(Some((
                            axum::body::Bytes::from(chunk.to_vec()),
                            (upstream, decoder, false),
                        )))
                    }
                    Ok(None) => {
                        decoder.finish();
                        Ok(None)
                    }
                    Err(error) => Err(error.without_url().into()),
                }
            },
        );
        let body = reqwest::Body::wrap_stream(stream);
        let builder = reqwest::ResponseBuilderExt::url(
            axum::http::Response::builder()
                .status(status)
                .version(version),
            url,
        );
        let mut response: reqwest::Response = builder
            .body(body)
            .expect("fixed Google Ultra replay response headers")
            .into();
        *response.headers_mut() = headers;
        *response.extensions_mut() = extensions;
        response
    }
}

pub(crate) fn prepare(
    builder: reqwest::RequestBuilder,
    scope: Option<ConversationScope<'_>>,
) -> Option<(reqwest::RequestBuilder, Option<ReplayDecoder>)> {
    let Some(scope) = scope else {
        return Some((builder, None));
    };
    let (client, request) = builder.build_split();
    let mut request = request.ok()?;
    if request.method() != reqwest::Method::POST
        || !request
            .url()
            .path()
            .ends_with("interactions:createPerUserQuota")
    {
        return Some((reqwest::RequestBuilder::from_parts(client, request), None));
    }
    let Some(scope) = scope.digest_for(request.url().as_str()) else {
        return Some((reqwest::RequestBuilder::from_parts(client, request), None));
    };
    let body_bytes = request
        .body()
        .and_then(reqwest::Body::as_bytes)
        .map(<[u8]>::to_vec);
    let mut decoder = ReplayDecoder::new(scope);
    if let Some(bytes) = body_bytes
        && let Ok(mut body) = serde_json::from_slice::<Value>(&bytes)
        && body.is_object()
        && restore(&mut body, &decoder.scope)
        && let Ok(encoded) = serde_json::to_vec(&body)
    {
        decoder.restored = true;
        *request.body_mut() = Some(encoded.into());
        request
            .headers_mut()
            .remove(reqwest::header::CONTENT_LENGTH);
    }
    Some((
        reqwest::RequestBuilder::from_parts(client, request),
        Some(decoder),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn thought(signature: &str) -> Value {
        json!({
            "type": "thought",
            "summary": [{"type": "text", "text": "synthetic summary"}],
            "signature": signature
        })
    }

    fn call(id: &str, name: &str, arguments: Value) -> Value {
        json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments})
    }

    fn result(id: &str) -> Value {
        json!({"type":"function_call_output","call_id":id,"output":"ok"})
    }

    #[test]
    fn restore_inserts_signed_thought_before_matching_call_group() {
        let scope = "scope-one";
        let response = json!({
            "status": "requires_action",
            "steps": [
                thought("sig-a"),
                call("call-a", "title", json!({"a":1,"b":2})),
                thought("sig-b"),
                call("call-b", "other", json!({}))
            ]
        });
        observe_payload(
            serde_json::to_vec(&response).unwrap().as_slice(),
            "application/json",
            scope,
        );
        let mut body = json!({
            "input": [
                {"role":"user","content":"fixture"},
                call("call-a", "title", json!({"b":2,"a":1})),
                call("call-b", "other", json!({})),
                result("call-a"),
                result("call-b")
            ]
        });
        assert!(restore(&mut body, scope));
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 7);
        assert_eq!(input[1]["type"], "thought");
        assert_eq!(input[1]["signature"], "sig-a");
        assert_eq!(input[2]["call_id"], "call-a");
        assert_eq!(input[3]["type"], "thought");
        assert_eq!(input[3]["signature"], "sig-b");
        assert_eq!(input[4]["call_id"], "call-b");
        assert!(
            !restore(&mut body, scope),
            "explicit thoughts are not duplicated"
        );
    }

    #[test]
    fn restore_requires_exact_call_arguments_and_result_order() {
        let scope = "scope-two";
        let response = json!({
            "status": "completed",
            "steps": [thought("sig-a"), call("call-a", "title", json!({"a":1,"b":2}))]
        });
        observe_payload(
            serde_json::to_vec(&response).unwrap().as_slice(),
            "application/json",
            scope,
        );
        for bad in [
            json!([
                call("call-a", "title", json!({"a":9,"b":2})),
                result("call-a")
            ]),
            json!([
                call("call-a", "renamed", json!({"a":1,"b":2})),
                result("call-a")
            ]),
            json!([call("call-a", "title", json!({"a":1,"b":2}))]),
            json!([call("call-a", "title", json!({"a":1,"b":2})), {"role":"user","content":"next"}, result("call-a")]),
        ] {
            let mut body = json!({"input": bad});
            assert!(!restore(&mut body, scope));
        }
        let mut body = json!({"input": [
            call("call-a", "title", json!({"a":1,"b":2})),
            result("call-a")
        ]});
        assert!(restore(&mut body, scope));
        assert_eq!(body["input"][0]["signature"], "sig-a");
    }

    #[test]
    fn sse_observation_reconstructs_signed_thought_and_call() {
        let scope = "scope-sse";
        let events = [
            json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"synthetic summary"}}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"sig-sse"}}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"step.start","index":1,"step":{"id":"call-sse","type":"function_call","name":"title","arguments":{}}}),
            json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":"{\"a\":1,\"b\":2}"}}),
            json!({"event_type":"step.stop","index":1}),
            json!({"event_type":"interaction.completed","interaction":{"status":"requires_action"}}),
        ];
        let mut payload = String::new();
        for event in events {
            payload.push_str("data: ");
            payload.push_str(&event.to_string());
            payload.push_str("\n\n");
        }
        observe_payload(payload.as_bytes(), "text/event-stream", scope);
        let mut body = json!({"input": [
            call("call-sse", "title", json!({"b":2,"a":1})),
            result("call-sse")
        ]});
        assert!(restore(&mut body, scope));
        assert_eq!(body["input"][0]["signature"], "sig-sse");
        assert_eq!(body["input"][0]["summary"][0]["text"], "synthetic summary");
    }

    #[test]
    fn previous_interaction_id_skips_replay_and_scopes_are_isolated() {
        let scope = "scope-a";
        let response = json!({
            "status": "completed",
            "steps": [thought("sig-a"), call("call-a", "title", json!({}))]
        });
        observe_payload(
            serde_json::to_vec(&response).unwrap().as_slice(),
            "application/json",
            scope,
        );
        let mut continued = json!({
            "previous_interaction_id": "int_1",
            "input": [call("call-a", "title", json!({})), result("call-a")]
        });
        assert!(!restore(&mut continued, scope));
        let mut foreign = json!({"input": [call("call-a", "title", json!({})), result("call-a")]});
        assert!(!restore(&mut foreign, "scope-b"));
        assert!(restore(&mut foreign, scope));
        assert_eq!(foreign["input"][0]["signature"], "sig-a");
    }
}
