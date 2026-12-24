use super::UpstreamStream;
use crate::protocol::response_events;
use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use serde_json::Value;

pub(super) type ResponsesEventStream = UpstreamStream<Value>;

/// Keep provider bytes separate from events already normalized by Relay.
pub(super) enum StreamInput {
    Wire {
        first: Option<Bytes>,
        remaining: UpstreamStream,
    },
    Responses(ResponsesEventStream),
}

pub(super) enum StreamChunk {
    Wire(Bytes),
    Responses(Value),
}

impl StreamInput {
    pub(super) fn wire(first: Bytes, remaining: UpstreamStream) -> Self {
        Self::Wire {
            first: Some(first),
            remaining,
        }
    }

    pub(super) async fn next(&mut self) -> Option<Result<StreamChunk, reqwest::Error>> {
        match self {
            Self::Wire { first, remaining } => {
                let bytes = match first.take() {
                    Some(first) => Ok(first),
                    None => remaining.next().await?,
                };
                Some(bytes.map(StreamChunk::Wire))
            }
            Self::Responses(events) => events
                .next()
                .await
                .map(|event| event.map(StreamChunk::Responses)),
        }
    }

    pub(super) fn into_wire(self) -> UpstreamStream {
        match self {
            Self::Wire { first, remaining } => {
                Box::pin(stream::iter(first.map(Ok)).chain(remaining))
            }
            Self::Responses(events) => {
                Box::pin(events.map(|event| event.map(encode_responses_event)))
            }
        }
    }
}

pub(super) fn encode_responses_event(event: Value) -> Bytes {
    let mut frame = Vec::new();
    response_events::append_sse(&mut frame, &event);
    Bytes::from(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::sse;
    use serde_json::json;

    #[test]
    fn encode_responses_event_keeps_multiline_types_in_json_only() {
        let event = json!({"type":"synthetic\r\nextension","value":1});
        let frame = encode_responses_event(event.clone());
        assert!(frame.starts_with(b"data: "));
        assert_eq!(sse::event_end(&frame), Some(frame.len()));
        assert_eq!(
            serde_json::from_slice::<Value>(&sse::event_data(&frame)).unwrap(),
            event
        );
    }
}
