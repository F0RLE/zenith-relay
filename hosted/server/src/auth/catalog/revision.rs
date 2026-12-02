use crate::auth::parse_revision;
use serde::{Deserialize, Deserializer, de};

#[derive(Deserialize)]
#[serde(try_from = "String")]
pub(super) struct Digest(String);

impl Digest {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Digest {
    type Error = &'static str;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        if raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(raw))
        } else {
            Err("invalid revision digest")
        }
    }
}

pub(super) fn positive<'de, D: Deserializer<'de>>(input: D) -> Result<i64, D::Error> {
    let raw = String::deserialize(input)?;
    parse_revision(&raw)
        .filter(|&revision| revision > 0)
        .ok_or_else(|| de::Error::custom("expected a positive revision"))
}

#[cfg(test)]
mod tests {
    use super::Digest;
    use serde_json::{from_value, json};

    #[test]
    fn revision_digest_preserves_only_canonical_lower_hex() {
        let valid = "0123456789abcdef".repeat(4);
        assert_eq!(from_value::<Digest>(json!(valid)).unwrap().as_str(), valid);
        for invalid in [
            json!("a".repeat(63)),
            json!("a".repeat(65)),
            json!("A".repeat(64)),
            json!("g".repeat(64)),
            json!(format!("{}é", "a".repeat(62))),
            json!(null),
            json!(123),
        ] {
            assert!(from_value::<Digest>(invalid.clone()).is_err(), "{invalid}");
        }
    }
}
