//! Minimal content projection for the operator's Messages probe. The existing
//! native stream checks framing, block lifecycle, terminal status and usage.
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Content {
    reply: Value,
    arguments: Vec<String>,
    stopped: bool,
}

impl Content {
    pub(super) fn completed(&self) -> Option<&Value> {
        self.stopped.then_some(&self.reply)
    }

    pub(super) fn observe(&mut self, kind: &str, event: &Value) -> Option<()> {
        let index = || usize::try_from(event["index"].as_u64()?).ok();
        match kind {
            "message_start" => self.reply = json!({"content":[]}),
            "content_block_start" => {
                let blocks = self.reply["content"].as_array_mut()?;
                if index()? != blocks.len() || blocks.len() >= 32 {
                    return None;
                }
                let block = &event["content_block"];
                match block["type"].as_str()? {
                    "text" if block["text"].is_string() => {}
                    "tool_use" if block["input"].is_object() => {}
                    "thinking" if block["thinking"].is_string() => {}
                    "redacted_thinking" if block["data"].is_string() => {}
                    _ => return None,
                }
                blocks.push(block.clone());
                self.arguments.push(String::new());
            }
            "content_block_delta" => {
                let i = index()?;
                let block = self.reply["content"].get_mut(i)?;
                let delta = &event["delta"];
                let field = match (block["type"].as_str()?, delta["type"].as_str()?) {
                    ("text", "text_delta") => "text",
                    ("thinking", "thinking_delta") => "thinking",
                    ("thinking", "signature_delta") => "signature",
                    ("tool_use", "input_json_delta") => {
                        if !block["input"].as_object()?.is_empty() {
                            return None;
                        }
                        let input = self.arguments.get_mut(i)?;
                        input.push_str(delta["partial_json"].as_str()?);
                        return (input.len() <= 4096).then_some(());
                    }
                    _ => return None,
                };
                let Value::String(text) = block.as_object_mut()?.entry(field).or_insert(json!(""))
                else {
                    return None;
                };
                text.push_str(delta[field].as_str()?);
            }
            "content_block_stop" => {
                let i = index()?;
                let raw = self.arguments.get_mut(i)?;
                if !raw.is_empty() {
                    let input = crate::strict_json::parse_bounded_slice(raw.as_bytes(), 64).ok()?;
                    self.reply["content"][i]["input"] = input;
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.reply["stop_reason"] = json!(reason);
                }
            }
            "message_stop" => self.stopped = true,
            "ping" => {}
            _ => return None,
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{HostedStreamObservation, HostedTerminalKind, native::Messages};
    use super::*;

    #[test]
    fn a_probe_assembles_only_closed_native_blocks_and_strict_tool_arguments() {
        let start = json!({"type":"message_start","message":{"type":"message","role":"assistant",
            "id":"msg","model":"fixture","content":[],"usage":{"input_tokens":1,"output_tokens":0}}});
        let mut events = Messages::new(None, None);
        events.probe = Some(Box::default());
        let mut observe = |event: Value| {
            let result = events.observe(event["type"].as_str().unwrap(), &event);
            if !matches!(result, Ok(HostedStreamObservation::Terminal { .. })) {
                assert!(events.probe.as_ref().unwrap().completed().is_none());
            }
            result.unwrap()
        };
        observe(start);
        observe(json!({"type":"content_block_start","index":0,
            "content_block":{"type":"thinking","thinking":""}}));
        observe(json!({"type":"content_block_delta","index":0,
            "delta":{"type":"signature_delta","signature":"signed"}}));
        observe(json!({"type":"content_block_stop","index":0}));
        for index in 1..=2 {
            observe(json!({"type":"content_block_start","index":index,
                "content_block":{"type":"tool_use","id":format!("c{index}"),"name":"echo","input":{}}}));
            for fragment in [r#"{"value":"#, &format!("{index}}}")] {
                observe(json!({"type":"content_block_delta","index":index,
                    "delta":{"type":"input_json_delta","partial_json":fragment}}));
            }
            observe(json!({"type":"content_block_stop","index":index}));
        }
        observe(
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},
            "usage":{"output_tokens":24}}),
        );
        assert!(matches!(
            observe(json!({"type":"message_stop"})),
            HostedStreamObservation::Terminal {
                kind: HostedTerminalKind::Completed,
                text_delta: false,
                ..
            }
        ));
        let result = events.probe.as_ref().unwrap().completed().unwrap();
        assert_eq!(result["stop_reason"], "tool_use");
        assert_eq!(result["content"][0]["signature"], "signed");
        assert_eq!(result["content"][1]["input"]["value"], 1);
        assert_eq!(result["content"][2]["input"]["value"], 2);
        for fragment in [r#"{"value":0,"value":1}"#, r#"{"value":"#] {
            let mut projection = Content::default();
            projection.observe("message_start", &Value::Null).unwrap();
            projection
                .observe(
                    "content_block_start",
                    &json!({"index":0,"content_block":{"type":"tool_use","input":{}}}),
                )
                .unwrap();
            projection
                .observe(
                    "content_block_delta",
                    &json!({"index":0,"delta":{"type":"input_json_delta","partial_json":fragment}}),
                )
                .unwrap();
            assert!(
                projection
                    .observe("content_block_stop", &json!({"index":0}))
                    .is_none()
            );
        }
    }
}
