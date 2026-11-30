//! Stable JSON fingerprints without allocating a complete serialized copy.
use crate::json_size::JsonByteBudget;
use serde::Serialize;
use serde::ser::{SerializeMap, SerializeSeq};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{self, BufWriter, Write};

pub(crate) fn sha256(value: &(impl Serialize + ?Sized)) -> Result<[u8; 32], serde_json::Error> {
    sha256_with_len(value).map(|(digest, _)| digest)
}

pub(crate) fn sha256_with_len(
    value: &(impl Serialize + ?Sized),
) -> Result<([u8; 32], usize), serde_json::Error> {
    let mut writer = Sha256Writer::buffered(usize::MAX);
    serde_json::to_writer(&mut writer, value)?;
    writer.flush().map_err(serde_json::Error::io)?;
    Ok(writer.get_mut().finish())
}

/// Compare JSON structure without changing the outgoing object's key order.
pub(crate) fn canonical_sha256(value: &Value) -> Result<[u8; 32], serde_json::Error> {
    sha256(&Canonical(value))
}

/// Fingerprint selected object members without cloning their (possibly large) values.
pub(crate) fn canonical_fields_sha256<'a>(
    fields: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Result<[u8; 32], serde_json::Error> {
    sha256(&CanonicalFields::new(fields))
}

struct Canonical<'a>(&'a Value);

struct CanonicalFields<'a>(Vec<(&'a String, &'a Value)>);

impl<'a> CanonicalFields<'a> {
    fn new(fields: impl Iterator<Item = (&'a String, &'a Value)>) -> Self {
        let mut fields: Vec<_> = fields.collect();
        fields.sort_unstable_by(|left, right| left.0.cmp(right.0));
        Self(fields)
    }
}

impl Serialize for CanonicalFields<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, &Canonical(value))?;
        }
        map.end()
    }
}

impl Serialize for Canonical<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(object) => CanonicalFields::new(object.iter()).serialize(serializer),
            Value::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(&Canonical(item))?;
                }
                sequence.end()
            }
            value => value.serialize(serializer),
        }
    }
}

/// Hashes exact serialized bytes within a budget shared across digests.
pub(crate) struct Sha256Writer {
    digest: Sha256,
    budget: JsonByteBudget,
}

impl Sha256Writer {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            digest: Sha256::new(),
            budget: JsonByteBudget::new(max_bytes),
        }
    }

    pub(crate) fn buffered(max_bytes: usize) -> BufWriter<Self> {
        BufWriter::with_capacity(8 * 1024, Self::new(max_bytes))
    }

    /// Salt/domain bytes belong to the digest, not the JSON size or budget.
    pub(crate) fn update_prefix(&mut self, prefix: &[u8]) {
        self.digest.update(prefix);
    }

    /// Finish this digest without renewing the shared byte budget.
    pub(crate) fn finish(&mut self) -> ([u8; 32], usize) {
        (
            self.digest.finalize_reset().into(),
            self.budget.take_written(),
        )
    }
}

impl Write for Sha256Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.budget.write_all(bytes)?;
        self.digest.update(bytes);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn streaming_matches_buffered_json_for_escapes_numbers_and_large_payloads() {
        for value in [
            Value::Null,
            json!({"text":"Synthetic \"quotes\", \\paths,\r\n\tкириллица\u{0}","array":[true,1.25,null]}),
            serde_json::from_str::<Value>(r#"{"large":90071992547409931234567,"small":1e-100}"#)
                .unwrap(),
            json!({"synthetic_image":"abc/xyz+0123=".repeat(100_000)}),
        ] {
            let encoded = serde_json::to_vec(&value).unwrap();
            let expected: [u8; 32] = Sha256::digest(&encoded).into();
            assert_eq!(sha256(&value).unwrap(), expected);
            assert_eq!(sha256_with_len(&value).unwrap(), (expected, encoded.len()));
        }
        let slice = [json!("first"), json!({"second":2})];
        assert_eq!(
            sha256(&slice.as_slice()).unwrap(),
            sha256(&json!(slice)).unwrap()
        );
    }

    #[test]
    fn prefix_is_not_counted_and_finalizing_does_not_reopen_the_budget() {
        let mut writer = Sha256Writer::new(5);
        writer.update_prefix(b"salt");
        writer.write_all(b"null").unwrap();
        let expected: [u8; 32] = Sha256::digest(b"saltnull").into();
        assert_eq!(writer.finish(), (expected, 4));

        assert!(writer.write_all(b"42").is_err());
        writer.write_all(b"7").unwrap();
        let expected: [u8; 32] = Sha256::digest(b"7").into();
        assert_eq!(writer.finish(), (expected, 1));
        assert!(writer.write_all(b"0").is_err());
    }

    #[test]
    fn serialization_failure_is_returned_instead_of_a_partial_fingerprint() {
        struct Invalid;
        impl Serialize for Invalid {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("synthetic serialization failure"))
            }
        }
        assert!(sha256(&Invalid).is_err());
    }

    #[test]
    fn canonical_fingerprints_ignore_only_object_key_order() {
        let original: Value =
            serde_json::from_str(r#"{"z":[{"b":2,"a":1},"opaque {\"b\":2,\"a\":1}"],"a":true}"#)
                .unwrap();
        let original_bytes = serde_json::to_vec(&original).unwrap();
        let mut sorted = original.clone();
        sorted.sort_all_objects();
        assert_eq!(
            canonical_sha256(&original).unwrap(),
            sha256(&sorted).unwrap()
        );
        assert_eq!(
            canonical_sha256(&original).unwrap(),
            canonical_sha256(&sorted).unwrap()
        );
        assert_eq!(serde_json::to_vec(&original).unwrap(), original_bytes);
        let mut changed = original.clone();
        changed["z"].as_array_mut().unwrap().reverse();
        assert_ne!(
            canonical_sha256(&original).unwrap(),
            canonical_sha256(&changed).unwrap()
        );
        changed = original.clone();
        changed["z"][1] = json!("opaque {\"a\":1,\"b\":2}");
        assert_ne!(
            canonical_sha256(&original).unwrap(),
            canonical_sha256(&changed).unwrap()
        );
    }
}
