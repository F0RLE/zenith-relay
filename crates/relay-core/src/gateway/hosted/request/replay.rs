use super::{HostedTextRequest, ResponsesCache, socket};
use ring::hmac;
use serde_json::Value;
use std::io::{self, Write};
use subtle::ConstantTimeEq;

const MAX_ITEMS: usize = 4096;

/// Content-free proof of the last complete input and output on one socket.
pub struct HostedResponsesPrefix {
    settings: hmac::Tag,
    transcript: hmac::Tag,
    len: usize,
}

/// Ordered item digests from the full client input, even when only a suffix is sent.
pub struct HostedResponsesReplay {
    settings: hmac::Tag,
    transcript: hmac::Context,
    len: usize,
}

impl HostedTextRequest {
    /// The caller supplies a parent only after checking connection and lane
    /// ownership. A mismatch leaves the validated full request untouched.
    pub fn websocket_replay(
        &mut self,
        key: &hmac::Key,
        parent: Option<(&HostedResponsesPrefix, &str)>,
    ) -> Option<(HostedResponsesReplay, bool)> {
        let mut body: Value = serde_json::from_slice(self.body()).ok()?;
        if body["type"] != "response.create"
            || self.max_output_tokens == 0
            || body.get("previous_response_id").is_some()
        {
            return None;
        }
        let fields = body.as_object_mut()?;
        let Value::Array(mut items) = fields.shift_remove("input")? else {
            return None;
        };
        if !(1..=MAX_ITEMS).contains(&items.len()) {
            return None;
        }
        // Ignore envelope key order only. Tool schemas and items keep their
        // original order, contents, and opaque provider state.
        fields.sort_keys();
        let settings = value_tag(key, b"hosted-responses-replay-settings-v1\0", &body)?;
        let candidate = parent
            .filter(|(prefix, _)| prefix.len < items.len() && eq(&prefix.settings, &settings));
        let mut replay = HostedResponsesReplay {
            settings,
            transcript: hmac::Context::with_key(key),
            len: items.len(),
        };
        replay.transcript.update(b"hosted-responses-replay-v1\0");
        let mut matched = None;
        for (i, item) in items.iter().enumerate() {
            replay.add_item(key, item)?;
            if let Some((prefix, id)) = candidate
                && i + 1 == prefix.len
                && eq(&replay.transcript.clone().sign(), &prefix.transcript)
            {
                matched = Some((prefix.len, id));
            }
        }
        let mut continued = false;
        if let Some((prefix_len, id)) = matched {
            let fields = body.as_object_mut()?;
            fields.shift_remove("type");
            fields.insert("input".into(), Value::Array(items.split_off(prefix_len)));
            // Revalidate the suffix to recompute the byte bound and cache policy.
            if let Some(delta) = socket::body(body, None, None, Some(id))
                .filter(|delta| delta.body().len() < self.body().len())
            {
                *self = delta;
                continued = true;
            }
        }
        Some((replay, continued))
    }
}

impl HostedResponsesReplay {
    pub fn complete(mut self, key: &hmac::Key, response: &Value) -> Option<HostedResponsesPrefix> {
        let output = response["output"].as_array()?;
        if response["status"] != "completed"
            || response["truncation"] == "auto"
            || response
                .get("input_transformations")
                .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
            || output.is_empty()
            || self.len + output.len() > MAX_ITEMS
        {
            return None;
        }
        let mut cache = ResponsesCache::new(None)?;
        for item in output {
            if !matches!(
                item["type"].as_str(),
                Some("message" | "function_call" | "reasoning")
            ) || !item["id"]
                .as_str()
                .is_some_and(|id| crate::is_ascii_token(id, 256))
                || (!item["status"].is_null() && item["status"] != "completed")
            {
                return None;
            }
            socket::input_item(item, &mut cache)?;
            self.add_item(key, item)?;
        }
        Some(HostedResponsesPrefix {
            settings: self.settings,
            transcript: self.transcript.sign(),
            len: self.len + output.len(),
        })
    }

    fn add_item(&mut self, key: &hmac::Key, item: &Value) -> Option<()> {
        // Feed fixed-length tags, never prompt bytes, to the retained context.
        let tag = value_tag(key, b"hosted-responses-replay-item-v1\0", item)?;
        self.transcript.update(tag.as_ref());
        Some(())
    }
}

fn eq(left: &hmac::Tag, right: &hmac::Tag) -> bool {
    left.as_ref().ct_eq(right.as_ref()).into()
}

fn value_tag(key: &hmac::Key, domain: &[u8], value: &Value) -> Option<hmac::Tag> {
    let mut mac = hmac::Context::with_key(key);
    mac.update(domain);
    serde_json::to_writer(MacWriter(&mut mac), value).ok()?;
    Some(mac.sign())
}

struct MacWriter<'a>(&'a mut hmac::Context);

impl Write for MacWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::hosted::HostedSocketTurn;
    use serde_json::json;

    fn request(key: &hmac::Key, frame: &Value) -> HostedTextRequest {
        HostedSocketTurn::parse_native(&serde_json::to_vec(frame).unwrap(), key)
            .ok()
            .unwrap()
            .text
    }

    #[test]
    fn trims_only_a_proven_ordered_prefix_and_revalidates_the_suffix() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"fixture-key");
        let mut first = json!({
            "type":"response.create","model":"fixture","max_output_tokens":32,
            "prompt_cache_key":"fixture-cache", "prompt_cache_options":{"mode":"explicit"},
            "tools":[{"type":"function","name":"lookup","parameters":{
                "type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}}
            }}],
            "input":[{"role":"developer","content":[{"type":"input_text","text":"Stable.",
                "prompt_cache_breakpoint":{"mode":"explicit"}}]}]
        });
        let output = json!([
            {"type":"reasoning","id":"rs_fixture","summary":[],"encrypted_content":"opaque-test"},
            {"type":"function_call","id":"fc_fixture","status":"completed","call_id":"call_fixture",
                "name":"lookup","arguments":"{\"a\":\"value\"}"}
        ]);
        let mut initial = request(&key, &first);
        let prefix = initial
            .websocket_replay(&key, None)
            .unwrap()
            .0
            .complete(&key, &json!({"status":"completed","output":output}))
            .unwrap();
        assert_eq!(initial.cache_policy, 1);

        let items = first["input"].as_array_mut().unwrap();
        items.extend(output.as_array().unwrap().iter().cloned());
        let result = json!({"type":"function_call_output","call_id":"call_fixture","output":"OK"});
        items.push(result.clone());
        let mut exact = request(&key, &first);
        let (_, continued) = exact
            .websocket_replay(&key, Some((&prefix, "resp_fixture")))
            .unwrap();
        assert!(continued);
        let body: Value = serde_json::from_slice(exact.body()).unwrap();
        assert_eq!(body["input"], json!([result]));
        assert_eq!(body["previous_response_id"], "resp_fixture");
        assert_eq!(body["prompt_cache_options"], first["prompt_cache_options"]);
        assert_eq!(body["tools"], first["tools"]);
        assert_eq!(body["store"], false);
        assert_eq!(exact.input_bytes, exact.body().len());
        assert_eq!(exact.cache_policy, 4); // The reservation independently carries the parent's TTL.

        let mut early_edit = first.clone();
        early_edit["input"][0]["content"][0]["text"] = json!("Edited.");
        let mut opaque_edit = first.clone();
        opaque_edit["input"][1]["encrypted_content"] = json!("different-blob");
        let mut changed_tool = first.clone();
        changed_tool["tools"][0]["parameters"]["properties"]
            .as_object_mut()
            .unwrap()
            .shift_remove("a");
        changed_tool["tools"][0]["parameters"]["properties"]["a"] = json!({"type":"string"});
        let mut reordered = first.clone();
        reordered["input"].as_array_mut().unwrap().swap(0, 1);
        let mut same_history = first.clone();
        same_history["input"].as_array_mut().unwrap().pop();
        for frame in [
            early_edit,
            opaque_edit,
            changed_tool,
            reordered,
            same_history,
        ] {
            let mut text = request(&key, &frame);
            let original = text.body().to_vec();
            assert!(
                !text
                    .websocket_replay(&key, Some((&prefix, "resp_fixture")))
                    .unwrap()
                    .1
            );
            assert_eq!(text.body(), original);
        }
    }

    #[test]
    fn does_not_seed_proof_from_unreplayable_or_transformed_output() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"fixture-key");
        let frame = json!({"type":"response.create","model":"fixture","max_output_tokens":16,
            "input":[{"role":"user","content":"Fixture."}]});
        for response in [
            json!({"status":"completed","output":[]}),
            json!({"status":"incomplete","output":[]}),
            json!({"status":"completed","output":[{"type":"reasoning","id":"rs_fixture","summary":[]}]}),
            json!({"status":"completed","output":[{"type":"function_call","id":"fc_fixture","status":"incomplete",
                "call_id":"call_fixture","name":"lookup","arguments":"{"}]}),
            json!({"status":"completed","input_transformations":[{}],"output":[
                {"type":"function_call","id":"fc_fixture","call_id":"call_fixture",
                    "name":"lookup","arguments":"{}"}]}),
        ] {
            assert!(
                request(&key, &frame)
                    .websocket_replay(&key, None)
                    .unwrap()
                    .0
                    .complete(&key, &response)
                    .is_none()
            );
        }
    }
}
