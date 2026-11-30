use super::GatewayFailure;
use super::parse::{invalid_json, valid_stream_id, validate_request_size};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

#[derive(Deserialize)]
pub(in crate::gateway::websocket) struct RequestEnvelope<'a> {
    #[serde(borrow, default, rename = "type", deserialize_with = "present_value")]
    kind: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present_value")]
    stream_id: Option<&'a RawValue>,
}

// Explicit null is not the same as an absent stream identifier or event type.
fn present_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(deserializer).map(Some)
}

impl<'a> RequestEnvelope<'a> {
    pub(in crate::gateway::websocket) fn parse(bytes: &'a [u8]) -> Result<Self, GatewayFailure> {
        validate_request_size(bytes)?;
        crate::strict_json::validate_slice(bytes).map_err(invalid_json)?;
        Self::decode(bytes)
    }

    pub(super) fn error_stream_id(bytes: &'a [u8]) -> Option<String> {
        validate_request_size(bytes).ok()?;
        // Serde rejects repeated envelope fields, even if another local error
        // occurred before full validation. Never guess a lane from such a frame.
        Self::decode(bytes).ok()?.stream_id().ok().flatten()
    }

    fn decode(bytes: &'a [u8]) -> Result<Self, GatewayFailure> {
        if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(GatewayFailure::invalid_request(
                "request must be a JSON object",
            ));
        }
        serde_json::from_slice(bytes)
            .map_err(|_| GatewayFailure::invalid_request("request must be a valid JSON object"))
    }

    pub(in crate::gateway::websocket) fn stream_id(
        &self,
    ) -> Result<Option<String>, GatewayFailure> {
        self.stream_id
            .map(|raw| {
                serde_json::from_str::<String>(raw.get())
                    .ok()
                    .filter(|id| valid_stream_id(id))
                    .ok_or_else(GatewayFailure::invalid_stream_id)
            })
            .transpose()
    }

    pub(in crate::gateway::websocket) fn kind(&self) -> Result<Option<String>, GatewayFailure> {
        self.kind
            .map(|raw| {
                serde_json::from_str(raw.get())
                    .map_err(|_| GatewayFailure::invalid_request("invalid request type"))
            })
            .transpose()
    }
}
