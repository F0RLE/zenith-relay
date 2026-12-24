//! Format checks for client correlation metadata, not proof of state ownership.

use reqwest::header::HeaderMap;
use serde_json::{Map, Value};

pub(crate) const TURN_METADATA_HEADER: &str = "x-codex-turn-metadata";
pub(crate) const TURN_METADATA_FIELDS: &[&str] =
    &["turnMetadata", "turn_metadata", TURN_METADATA_HEADER];
pub(crate) const MAX_METADATA_BYTES: usize = 8192;

pub(crate) fn parse_metadata_object(raw: &str) -> Option<Map<String, Value>> {
    crate::bounded_json::from_slice_with_limit::<_, MAX_METADATA_BYTES>(raw.as_bytes()).ok()
}

pub(crate) fn normalize_correlation_id(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control))
        .then_some(value)
}

pub(crate) fn correlation_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    normalize_correlation_id(
        crate::transport::single_header(headers, name)?
            .to_str()
            .ok()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_metadata_is_bounded_and_must_be_an_object() {
        let exact = format!("{{{}}}", " ".repeat(MAX_METADATA_BYTES - 2));
        assert_eq!(parse_metadata_object(&exact), Some(Map::new()));
        assert!(parse_metadata_object(&format!("{exact} ")).is_none());
        for invalid in ["[]", "null", "false", "\"text\"", "{"] {
            assert!(parse_metadata_object(invalid).is_none(), "{invalid}");
        }
    }
}
