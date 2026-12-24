use super::proto::{Message, fields};
use super::{BAD_WIRE, LIMIT, Result, UNSUPPORTED, Value, append_json_event, id, json, strict};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

mod request;
mod tokens;
pub(super) use request::encode;

const MAX_SESSION_TURN_COUNTERS: usize = 4096;

#[derive(Default)]
struct TurnCounters {
    counters: HashMap<String, u64>,
    order: VecDeque<String>,
}

fn turn_counters() -> &'static Mutex<TurnCounters> {
    static STATE: OnceLock<Mutex<TurnCounters>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TurnCounters::default()))
}

pub(super) fn next_turn_index(session_id: &str) -> u64 {
    let mut state = turn_counters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !state.counters.contains_key(session_id) {
        if state.order.len() >= MAX_SESSION_TURN_COUNTERS
            && let Some(oldest) = state.order.pop_front()
        {
            state.counters.remove(&oldest);
        }
        state.order.push_back(session_id.to_owned());
        state.counters.insert(session_id.to_owned(), 0);
    }
    let counter = state.counters.get_mut(session_id).expect("inserted");
    let index = *counter;
    *counter = counter.saturating_add(1);
    index
}

pub(super) fn metadata(session: &str, device_key: &str) -> Vec<u8> {
    let version = super::super::client::devin_chat_client_version();
    let identity =
        crate::providers::account_device_identity::AccountDeviceIdentity::new(device_key);
    let mut meta = Message::default();
    meta.bytes(1, super::super::client::DEVIN_CHAT_CLIENT_NAME);
    meta.bytes(2, &version);
    meta.bytes(3, session);
    meta.bytes(4, "en");
    meta.bytes(5, identity.devin_os_token());
    meta.bytes(7, &version);
    meta.bytes(12, super::super::client::DEVIN_CHAT_CLIENT_NAME);
    // Field 31 is a stable per-account/session device fingerprint rendered as
    // 732 lowercase hex characters (366 bytes), never a fresh random value.
    let mut fingerprint = Vec::with_capacity(366);
    let mut counter = 0_u32;
    while fingerprint.len() < 366 {
        let mut digest = Sha256::new();
        digest.update(b"devin-device-seed\0");
        digest.update(device_key.as_bytes());
        digest.update([0]);
        digest.update(session.as_bytes());
        digest.update(counter.to_be_bytes());
        fingerprint.extend_from_slice(&digest.finalize());
        counter = counter.wrapping_add(1);
    }
    fingerprint.truncate(366);
    meta.bytes(31, hex::encode(fingerprint).as_bytes());
    let mut request = Message::default();
    request.bytes(1, meta.0);
    request.0
}

pub(super) fn models(bytes: &[u8]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for (field, value) in fields(bytes)? {
        if field != 1 {
            continue;
        }
        let mut uid = None;
        for (key, value) in fields(value.bytes()?)? {
            if key == 22 && uid.replace(value.text()?).is_some() {
                return Err(BAD_WIRE);
            }
        }
        let id = uid
            .filter(|id| crate::is_hosted_model_id(id))
            .ok_or(BAD_WIRE)?;
        if ids.len() >= crate::MAX_MODEL_LIST_LEN {
            return Err(BAD_WIRE);
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

// Completed history and completed RPC calls use the same contract. Streaming
// fragments are not individually required to be valid JSON.
fn complete_arguments(arguments: &str) -> bool {
    crate::strict_json::parse(arguments).is_ok_and(|v| v.is_object())
}

// A successful Connect EndStreamResponse is empty or carries a header
// multimap. Never treat a malformed trailer as permission to emit [DONE].
fn valid_trailer(trailer: &Value) -> bool {
    use reqwest::header::{HeaderName, HeaderValue};

    let Some(fields) = trailer.as_object() else {
        return false;
    };
    let Some(headers) = fields.get("metadata").and_then(Value::as_object) else {
        return fields.is_empty();
    };
    let valid_value = |v: &Value| v.as_str().is_some_and(|s| HeaderValue::from_str(s).is_ok());
    fields.len() == 1
        && headers.iter().all(|(name, values)| {
            HeaderName::from_bytes(name.as_bytes()).is_ok()
                && values.as_array().is_some_and(|v| v.iter().all(valid_value))
        })
}

pub(super) struct Chat {
    id: String,
    model: String,
    text: String,
    thought: String,
    calls: Vec<Call>,
    finish: Option<&'static str>,
    usage: tokens::Usage,
    trailer: bool,
    started: bool,
    bytes: usize,
}

impl Chat {
    pub(super) fn new(model: &str) -> Self {
        Self {
            id: format!("chatcmpl-{}", id()),
            model: model.into(),
            text: String::new(),
            thought: String::new(),
            calls: vec![],
            finish: None,
            usage: tokens::Usage::default(),
            trailer: false,
            started: false,
            bytes: 0,
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>, out: &mut Vec<u8>) {
        append_json_event(
            out,
            None,
            &json!({
                "object":"chat.completion.chunk","id":self.id,"model":self.model,
                "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
            }),
        );
    }

    fn tool(&mut self, bytes: &[u8]) -> Result<Value> {
        let (mut id, mut name, mut args) = ("", "", String::new());
        for (key, value) in fields(bytes)? {
            match key {
                1 => id = value.text()?,
                2 => name = value.text()?,
                3 => args.push_str(value.text()?),
                4 | 5 if !value.bytes()?.is_empty() => return Err(BAD_WIRE),
                6 if value.number()? != 0 => return Err(BAD_WIRE),
                _ => {}
            }
        }
        let existing = if id.is_empty() {
            self.calls.len().checked_sub(1)
        } else {
            self.calls.iter().position(|call| call.id == id)
        };
        let mut delta = json!({"function":{"arguments":args}});
        let index = match existing {
            Some(index) => {
                let saved = &mut self.calls[index].name;
                if !name.is_empty() && name != saved.as_str() {
                    if !saved.is_empty() || !crate::is_ascii_token(name, 128) {
                        return Err(BAD_WIRE);
                    }
                    saved.push_str(name);
                    delta["function"]["name"] = name.into();
                }
                index
            }
            None => {
                if !crate::is_ascii_token(id, 256)
                    || !name.is_empty() && !crate::is_ascii_token(name, 128)
                    || self.calls.len() >= 128
                {
                    return Err(BAD_WIRE);
                }
                delta["id"] = id.into();
                delta["type"] = "function".into();
                if !name.is_empty() {
                    delta["function"]["name"] = name.into();
                }
                self.calls.push(Call {
                    id: id.into(),
                    name: name.into(),
                    ..Default::default()
                });
                self.calls.len() - 1
            }
        };
        self.calls[index].arguments.push_str(&args);
        delta["index"] = index.into();
        Ok(json!({"tool_calls":[delta]}))
    }

    fn message(&mut self, bytes: &[u8], stream: bool, out: &mut Vec<u8>) -> Result<()> {
        let mut stop = None;
        for (key, field) in fields(bytes)? {
            let delta = match key {
                3 | 6 | 9 if self.finish.is_some() => return Err(BAD_WIRE),
                3 | 9 => {
                    let s = field.text()?;
                    let (text, name) = if key == 3 {
                        (&mut self.text, "content")
                    } else {
                        (&mut self.thought, "reasoning_content")
                    };
                    if !stream {
                        text.push_str(s);
                    }
                    json!({(name):s})
                }
                6 => self.tool(field.bytes()?)?,
                5 => {
                    let reason = match field.number()? {
                        0 => continue,
                        1 | 3 => "length",
                        2 | 4 => "stop",
                        10 => "tool_calls",
                        11 => "content_filter",
                        _ => return Err(BAD_WIRE),
                    };
                    if self.finish.is_some() || stop.replace(reason).is_some() {
                        return Err(BAD_WIRE);
                    }
                    continue;
                }
                7 => {
                    self.usage.observe(field.bytes()?)?;
                    continue;
                }
                28 => {
                    self.usage.dimensions(field.bytes()?)?;
                    continue;
                }
                _ => continue,
            };
            if stream {
                if !self.started {
                    self.chunk(json!({"role":"assistant"}), None, out);
                }
                self.chunk(delta, None, out);
            }
            self.started = true;
            if out.len() > LIMIT {
                return Err(BAD_WIRE);
            }
        }
        if let Some(reason) = stop {
            self.finish = Some(reason);
        }
        Ok(())
    }

    pub(super) fn decode(
        &mut self,
        buffer: &mut Vec<u8>,
        stream: bool,
        eof: bool,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let mut offset = 0;
        while let Some(header) = buffer.get(offset..offset + 5) {
            let length = u32::from_be_bytes(header[1..].try_into().map_err(|_| BAD_WIRE)?) as usize;
            if self.trailer || !matches!(header[0], 0 | 2) || length > LIMIT - 5 {
                return Err(BAD_WIRE);
            }
            let end = offset + 5 + length;
            let Some(bytes) = buffer.get(offset + 5..end) else {
                break;
            };
            self.bytes += 5 + length;
            if self.bytes > LIMIT {
                return Err(BAD_WIRE);
            }
            if header[0] == 2 {
                if !valid_trailer(&strict(bytes)?) {
                    return Err(BAD_WIRE);
                }
                self.trailer = true;
            } else {
                self.message(bytes, stream, out)?;
            }
            offset = end;
        }
        buffer.drain(..offset);
        if eof {
            if !self.trailer || !buffer.is_empty() {
                return Err(BAD_WIRE);
            }
            self.complete(stream, out)?;
        }
        Ok(())
    }

    fn complete(&self, stream: bool, out: &mut Vec<u8>) -> Result<()> {
        let mut reason = self.finish.ok_or(BAD_WIRE)?;
        let usage = self.usage.value()?;
        if reason == "tool_calls" && self.calls.is_empty()
            || !self.started && reason != "content_filter"
        {
            return Err(BAD_WIRE);
        }
        if !self.calls.is_empty() && matches!(reason, "stop" | "tool_calls") {
            for call in &self.calls {
                if call.name.is_empty() || !complete_arguments(&call.arguments) {
                    return Err(BAD_WIRE);
                }
            }
            reason = "tool_calls";
        }
        if stream {
            self.chunk(json!({}), Some(reason), out);
            if let Some(usage) = &usage {
                let receipt = json!({
                    "id":self.id,"model":self.model,
                    "object":"chat.completion.chunk","choices":[],"usage":usage
                });
                append_json_event(out, None, &receipt);
            }
            out.extend_from_slice(b"data: [DONE]\n\n");
        } else {
            let mut message = json!({"role":"assistant","content":self.text});
            if !self.thought.is_empty() {
                message["reasoning_content"] = json!(self.thought);
            }
            if !self.calls.is_empty() {
                message["tool_calls"] = self.calls.iter().map(|c| json!({
                    "id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments}
                })).collect();
            }
            let reply = json!({"id":self.id,"model":self.model,"object":"chat.completion",
                "choices":[{"index":0,"message":message,"finish_reason":reason}],"usage":usage});
            serde_json::to_writer(out, &reply).map_err(|_| BAD_WIRE)?;
        }
        Ok(())
    }
}
