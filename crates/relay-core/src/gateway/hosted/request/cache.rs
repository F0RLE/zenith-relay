use super::only;
use ring::hmac;
use serde_json::Value;

const SHORT: i16 = 1;
const LONG: i16 = 2;
const DISABLED: i16 = 4;

pub(super) fn scope_key(label: &str, key: Option<&hmac::Key>) -> Option<Option<String>> {
    if label.is_empty() || label.len() > 64 || label.chars().any(char::is_control) {
        return None;
    }
    Some(key.map(|key| {
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"hosted-responses-cache-v1\0");
        mac.update(label.as_bytes());
        hex::encode(mac.sign().as_ref())
    }))
}

fn lifetime(value: Option<&Value>, short: &str, long: &str) -> Option<i16> {
    match value {
        None => Some(SHORT),
        Some(v) if v == short => Some(SHORT),
        Some(v) if v == long => Some(LONG),
        _ => None,
    }
}

pub(super) struct ResponsesCache {
    configured: bool,
    implicit: bool,
    default: i16,
    marked: i16,
    pub(super) prewarm: bool,
}

impl ResponsesCache {
    pub(super) fn new(options: Option<&Value>) -> Option<Self> {
        let mut result = Self {
            configured: options.is_some(),
            implicit: true,
            default: SHORT,
            marked: 0,
            prewarm: false,
        };
        if let Some(options) = options {
            only(options, &["mode", "ttl", "prewarm"])?;
            result.implicit = match options.get("mode") {
                None => true,
                Some(mode) if mode == "implicit" => true,
                Some(mode) if mode == "explicit" => false,
                _ => return None,
            };
            result.default = lifetime(options.get("ttl"), "30m", "12h")?;
            result.prewarm = options.get("prewarm").map_or(Some(false), Value::as_bool)?;
        }
        Some(result)
    }

    pub(super) fn mark(&mut self, value: &Value) -> Option<()> {
        only(value, &["mode", "ttl"])?;
        if value["mode"] != "explicit" {
            return None;
        }
        self.marked |= match value.get("ttl") {
            None => self.default,
            ttl => lifetime(ttl, "30m", "12h")?,
        };
        Some(())
    }

    pub(super) fn policy(&self) -> i16 {
        match (self.configured, self.implicit, self.marked) {
            (false, _, 0) => 0,
            (_, true, marked) => marked | self.default,
            (_, false, 0) => DISABLED,
            (_, false, marked) => marked,
        }
    }

    pub(super) fn routing_key(
        &self,
        key: &hmac::Key,
        label: &str,
        model: &str,
    ) -> Option<[u8; 32]> {
        if self.prewarm || self.policy() == DISABLED {
            return None;
        }
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"hosted-responses-cache-routing-v1\0");
        mac.update(label.as_bytes());
        mac.update(b"\0");
        mac.update(model.as_bytes());
        Some(mac.sign().as_ref().try_into().unwrap())
    }
}

#[derive(Default)]
pub(super) struct ClaudeCache {
    marked: i16,
    slots: usize,
    last_block: Option<i16>,
}

impl ClaudeCache {
    pub(super) fn has_breakpoints(&self) -> bool {
        self.slots != 0
    }

    pub(super) fn block(&mut self, value: Option<&Value>) -> Option<()> {
        self.last_block = match value.filter(|value| !value.is_null()) {
            None => None,
            Some(value) => {
                let ttl = claude_ttl(value)?;
                self.mark(ttl)?;
                Some(ttl)
            }
        };
        Some(())
    }

    fn mark(&mut self, ttl: i16) -> Option<()> {
        if self.slots >= 4 || (ttl == LONG && self.marked & SHORT != 0) {
            return None;
        }
        self.slots += 1;
        self.marked |= ttl;
        Some(())
    }

    pub(super) fn policy(mut self, automatic: Option<&Value>) -> Option<i16> {
        if let Some(automatic) = automatic.filter(|value| !value.is_null()) {
            let ttl = claude_ttl(automatic)?;
            match self.last_block {
                Some(last) if ttl == last => (),
                Some(_) => return None,
                None => self.mark(ttl)?,
            }
        }
        Some(self.marked)
    }
}

fn claude_ttl(value: &Value) -> Option<i16> {
    only(value, &["type", "ttl"])?;
    (value["type"] == "ephemeral").then_some(())?;
    lifetime(value.get("ttl"), "5m", "1h")
}
