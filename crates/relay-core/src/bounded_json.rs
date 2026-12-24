//! Size-limited JSON for local configuration and fixture records.
use crate::json_size::BoundedJsonWriter;
use serde::{Deserialize, Serialize};
use std::io;
use zeroize::Zeroizing;

const MAX_BYTES: usize = 4 * 1024 * 1024;

fn checked_input<const LIMIT: usize>(input: &[u8]) -> serde_json::Result<&[u8]> {
    if input.len() > LIMIT {
        return Err(serde_json::Error::io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "JSON record exceeds its byte limit",
        )));
    }
    Ok(input)
}

pub fn from_slice<'de, T: Deserialize<'de>>(input: &'de [u8]) -> serde_json::Result<T> {
    from_slice_with_limit::<T, MAX_BYTES>(input)
}

pub fn from_slice_with_limit<'de, T: Deserialize<'de>, const LIMIT: usize>(
    input: &'de [u8],
) -> serde_json::Result<T> {
    // Keep serde_json's recursion limit enabled. Callers validate field semantics
    // and enforce any smaller format-specific limit before using the result.
    serde_json::from_slice(checked_input::<LIMIT>(input)?)
}

pub fn from_str<'de, T: Deserialize<'de>>(input: &'de str) -> serde_json::Result<T> {
    from_slice(input.as_bytes())
}

/// Render JSON without growing the output beyond the caller's byte budget.
pub fn to_string_with_limit(
    value: &(impl Serialize + ?Sized),
    max_bytes: usize,
    pretty: bool,
) -> serde_json::Result<String> {
    String::from_utf8(to_vec_with_limit(value, max_bytes, pretty)?)
        .map_err(|err| serde_json::Error::io(io::Error::new(io::ErrorKind::InvalidData, err)))
}

pub(crate) fn to_vec_with_limit(
    value: &(impl Serialize + ?Sized),
    max_bytes: usize,
    pretty: bool,
) -> serde_json::Result<Vec<u8>> {
    let mut output = BoundedJsonWriter::with_sink(Vec::new(), max_bytes);
    if pretty {
        serde_json::to_writer_pretty(&mut output, value)?;
    } else {
        serde_json::to_writer(&mut output, value)?;
    }
    Ok(output.into_inner())
}

/// Bound plaintext during serialization and wipe the buffer even on error.
pub fn to_zeroizing_vec_with_limit(
    value: &(impl Serialize + ?Sized),
    max_bytes: usize,
) -> serde_json::Result<Zeroizing<Vec<u8>>> {
    let mut output = BoundedJsonWriter::with_sink(Zeroizing::new(Vec::new()), max_bytes);
    serde_json::to_writer(&mut output, value)?;
    Ok(output.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn size_and_nesting_limits_apply_before_acceptance() {
        assert!(from_slice_with_limit::<Value, 2>(b"[]").is_ok());
        assert!(
            from_slice_with_limit::<Value, 1>(b"[]")
                .unwrap_err()
                .is_io()
        );
        let at_limit = format!("\"{}\"", "x".repeat(MAX_BYTES - 2));
        assert!(from_str::<Value>(&at_limit).is_ok());
        let too_large = format!("{at_limit} ");
        assert!(from_str::<Value>(&too_large).unwrap_err().is_io());
        assert!(
            from_slice::<Value>(too_large.as_bytes())
                .unwrap_err()
                .is_io()
        );
        let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
        assert!(from_str::<Value>(&deep).is_err());
        assert!(from_slice::<Value>(&[0xff]).is_err());
        assert!(from_str::<Value>("{} false").is_err());
    }

    #[test]
    fn strict_fields_and_borrowed_values_keep_their_contracts() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record<'a> {
            value: &'a str,
        }
        let input = r#"{"value":"synthetic"}"#;
        assert_eq!(from_str::<Record<'_>>(input).unwrap().value, "synthetic");
        assert!(from_str::<Record<'_>>(r#"{"value":"synthetic","extra":1}"#).is_err());
    }

    #[test]
    fn encoding_enforces_the_actual_format_and_utf8_byte_budget() {
        let value = serde_json::json!({"synthetic": ["é", "\n"]});
        let compact = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            *to_zeroizing_vec_with_limit(&value, compact.len()).unwrap(),
            compact
        );
        assert_eq!(
            to_zeroizing_vec_with_limit(&value, compact.len() - 1)
                .unwrap_err()
                .io_error_kind(),
            Some(io::ErrorKind::FileTooLarge)
        );
        for (pretty, expected) in [
            (false, serde_json::to_string(&value).unwrap()),
            (true, serde_json::to_string_pretty(&value).unwrap()),
        ] {
            assert_eq!(
                to_string_with_limit(&value, expected.len(), pretty).unwrap(),
                expected
            );
            assert!(
                to_string_with_limit(&value, expected.len() - 1, pretty)
                    .unwrap_err()
                    .is_io()
            );
        }
    }
}
