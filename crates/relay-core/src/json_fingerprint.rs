//! Stable JSON fingerprints without allocating a complete serialized copy.
use crate::json_size::{BoundedJsonWriter, JsonSink};
use serde::Serialize;
use serde::ser::{SerializeMap, SerializeSeq};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufWriter, Write};

pub(crate) fn sha256(value: &(impl Serialize + ?Sized)) -> Result<[u8; 32], serde_json::Error> {
    sha256_with_len(value).map(|(digest, _)| digest)
}

pub(crate) fn sha256_with_len(
    value: &(impl Serialize + ?Sized),
) -> Result<([u8; 32], usize), serde_json::Error> {
    JsonFingerprinter::new(&[], usize::MAX).fingerprint(value)
}

/// Compare JSON structure without changing the outgoing object's key order.
pub(crate) fn canonical_sha256(value: &Value) -> Result<[u8; 32], serde_json::Error> {
    JsonFingerprinter::new(&[], usize::MAX).canonical_value(value)
}

/// Fingerprint selected object members without cloning their (possibly large) values.
pub(crate) fn canonical_fields_sha256<'a>(
    fields: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Result<[u8; 32], serde_json::Error> {
    JsonFingerprinter::new(&[], usize::MAX).canonical_fields(fields)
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
pub(crate) type Sha256Writer = BoundedJsonWriter<Sha256>;

impl JsonSink for Sha256 {
    fn append(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }
}

impl Sha256Writer {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self::with_sink(Sha256::new(), max_bytes)
    }

    /// Salt/domain bytes belong to the digest, not the JSON size or budget.
    pub(crate) fn update_prefix(&mut self, prefix: &[u8]) {
        self.inner_mut().update(prefix);
    }

    /// Finish this digest without renewing the shared byte budget.
    pub(crate) fn finish(&mut self) -> ([u8; 32], usize) {
        (
            self.inner_mut().finalize_reset().into(),
            self.take_written(),
        )
    }
}

pub(crate) struct JsonFingerprinter<'a> {
    prefix: &'a [u8],
    writer: BufWriter<Sha256Writer>,
}

impl<'a> JsonFingerprinter<'a> {
    pub(crate) fn new(prefix: &'a [u8], max_bytes: usize) -> Self {
        Self {
            prefix,
            writer: BufWriter::with_capacity(8 * 1024, Sha256Writer::new(max_bytes)),
        }
    }

    pub(crate) fn canonical_value(&mut self, value: &Value) -> Result<[u8; 32], serde_json::Error> {
        self.fingerprint(&Canonical(value)).map(|(hash, _)| hash)
    }

    pub(crate) fn canonical_fields<'v>(
        &mut self,
        fields: impl Iterator<Item = (&'v String, &'v Value)>,
    ) -> Result<[u8; 32], serde_json::Error> {
        self.fingerprint(&CanonicalFields::new(fields))
            .map(|(hash, _)| hash)
    }

    /// Flush each value before resetting its digest. An error ends the capture.
    pub(crate) fn fingerprint(
        &mut self,
        value: &(impl Serialize + ?Sized),
    ) -> Result<([u8; 32], usize), serde_json::Error> {
        if !self.prefix.is_empty() {
            self.writer.get_mut().update_prefix(self.prefix);
        }
        serde_json::to_writer(&mut self.writer, value)?;
        self.writer.flush().map_err(serde_json::Error::io)?;
        Ok(self.writer.get_mut().finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::random_bytes;
    use serde_json::{Value, json};

    #[test]
    fn canonical_history_batch_keeps_each_item_and_turn_digest_independent() {
        let mut batch = JsonFingerprinter::new(&[], usize::MAX);
        for length in [0, 1, 8189, 8192, 32769, 5, 0] {
            let payload = "x".repeat(length);
            let item = json!({"z":{"b":[2,1],"a":payload},"a":true,"ignored":false});
            let fields = item
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| *k != "ignored");
            let expected = format!(r#"{{"a":true,"z":{{"a":"{payload}","b":[2,1]}}}}"#);
            let digest: [u8; 32] = Sha256::digest(expected.as_bytes()).into();
            assert_eq!(batch.canonical_fields(fields).unwrap(), digest);
            let turn = json!(format!("trace-{length}"));
            assert_eq!(
                batch.canonical_value(&turn).unwrap(),
                sha256(&turn).unwrap()
            );
        }
    }

    #[test]
    fn streaming_matches_buffered_json_for_escapes_numbers_and_large_payloads() {
        let prefix = random_bytes::<32>();
        let mut batch = JsonFingerprinter::new(&prefix, usize::MAX);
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

            let mut salted = Sha256::new();
            salted.update(prefix);
            salted.update(&encoded);
            let expected: [u8; 32] = salted.finalize().into();
            assert_eq!(
                batch.fingerprint(&value).unwrap(),
                (expected, encoded.len())
            );
        }
        let slice = [json!("first"), json!({"second":2})];
        assert_eq!(
            sha256(&slice.as_slice()).unwrap(),
            sha256(&json!(slice)).unwrap()
        );
    }

    #[test]
    fn buffered_values_share_one_limit_across_flushes() {
        let prefix = random_bytes::<32>();
        let large = json!("x".repeat(16 * 1024));
        let large_bytes = 16 * 1024 + 2;
        let mut batch = JsonFingerprinter::new(&prefix, 4 + large_bytes);
        assert_eq!(batch.fingerprint(&Value::Null).unwrap().1, 4);
        assert_eq!(batch.fingerprint(&large).unwrap().1, large_bytes);
        assert!(batch.fingerprint(&Value::Null).unwrap_err().is_io());

        let mut batch = JsonFingerprinter::new(&prefix, large_bytes - 1);
        assert!(batch.fingerprint(&large).unwrap_err().is_io());
    }

    #[test]
    fn prefix_is_not_counted_and_finalizing_does_not_reopen_the_budget() {
        let prefix = random_bytes::<32>();
        let mut writer = Sha256Writer::new(5);
        writer.update_prefix(&prefix);
        writer.write_all(b"null").unwrap();
        let expected: [u8; 32] = Sha256::new()
            .chain_update(prefix)
            .chain_update(b"null")
            .finalize()
            .into();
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
