/// A non-empty ASCII token no longer than `max_len` bytes.
///
/// Letters, digits, `-`, and `_` are allowed. Callers that trim or add another
/// rule, such as a required prefix, keep that rule at the call site.
pub fn is_ascii_token(token: &str, max_len: usize) -> bool {
    !token.is_empty()
        && token.len() <= max_len
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Secret-reference form of [`is_ascii_token`]. `:` separates the reference kind.
pub fn is_ascii_ref(reference: &str, max_len: usize) -> bool {
    !reference.is_empty()
        && reference.len() <= max_len
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
}

/// Exact Hosted catalog and Responses model ID, without trimming or case folding.
pub fn is_hosted_model_id(id: &str) -> bool {
    hosted_model_id(id, b"._:/-")
}

/// Path segments and non-router Messages IDs have no provider prefix or variant separator.
pub fn is_hosted_bare_model_id(id: &str) -> bool {
    hosted_model_id(id, b"._-")
}

fn hosted_model_id(id: &str, separators: &[u8]) -> bool {
    (1..=128).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || separators.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_model_id_has_ascii_and_length_bounds() {
        for model in ["1", "A_B-1.v2", &"a".repeat(128)] {
            assert!(is_hosted_model_id(model), "{model:?}");
            assert!(is_hosted_bare_model_id(model), "{model:?}");
        }
        for model in ["provider/A_B-1.v2", "A_B-1.v2:fast", "provider/A:fast"] {
            assert!(is_hosted_model_id(model), "{model:?}");
            assert!(!is_hosted_bare_model_id(model), "{model:?}");
        }
        for model in [
            "",
            ".model",
            "gpt 1",
            "gpt|1",
            "gpt-λ",
            "gpt\n",
            &"a".repeat(129),
        ] {
            assert!(!is_hosted_model_id(model), "{model:?}");
            assert!(!is_hosted_bare_model_id(model), "{model:?}");
        }
    }
}
