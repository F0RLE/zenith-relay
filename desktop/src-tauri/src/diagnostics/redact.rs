//! Redaction for diagnostic text.
//!
//! Logs may keep operation names and error codes. Credentials, account-like
//! tokens, emails, and raw free-form text do not.

use super::{MAX_TEXT_BYTES, REDACTED};

mod secrets;

pub(super) fn safe_detail(detail_text: &str) -> String {
    safe_text(detail_text, MAX_TEXT_BYTES)
}

pub(super) fn safe_operation(operation: &str) -> String {
    match operation {
        "account-subscription-probe" | "account-reauthentication" => operation.to_string(),
        _ => safe_text(operation, 120),
    }
}

/// Preserve only the small, canonical alphabet used by diagnostic/error
/// codes.  Running codes through `safe_text` would treat prefixes such as
/// `source_` as identity-like text and turn useful labels into
/// `source_[redacted]`.
pub(super) fn safe_code(code_text: &str) -> String {
    let normalized_code = code_text.trim();
    if !normalized_code.is_empty()
        && normalized_code.len() <= 64
        && normalized_code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        secrets::redact_code_token(&normalized_code.to_ascii_lowercase())
    } else {
        REDACTED.to_string()
    }
}

pub(super) fn safe_text(raw_text: &str, max_bytes: usize) -> String {
    let normalized_text = raw_text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let normalized_text = normalized_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let redacted = secrets::redact_secrets(&normalized_text);
    truncate_text(&redacted, max_bytes)
}

pub(super) fn truncate_text(text: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let ellipsis = "…";
    let mut end = max_bytes.saturating_sub(ellipsis.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &text[..end], ellipsis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_operation_names_are_preserved_only_in_the_operation_field() {
        let operation = "account-subscription-probe";
        assert_eq!(safe_operation(operation), operation);
        assert_eq!(
            safe_operation("account-reauthentication"),
            "account-reauthentication"
        );
        assert_eq!(
            safe_detail("account-reauthentication"),
            "account-[redacted]"
        );
        assert_eq!(safe_operation("account-import"), "account-import");
        assert_eq!(safe_detail(operation), "account-[redacted]");
        for value in [
            "account-subscription-probe-private",
            "account-subscription-probe_123456",
            "account-reauthentication-private",
            "account-untrustedlongopaqueidentifier",
            "Bearer account-subscription-probe",
            "operator@example.test",
            "https://user:account-subscription-probe@example.test/",
            r#"{"access_token":"account-subscription-probe"}"#,
        ] {
            let redacted = safe_operation(value);
            assert!(redacted.contains(REDACTED));
            assert!(!redacted.contains(operation));
        }
    }

    #[test]
    fn error_code_fields_redact_recognized_credential_tokens() {
        for value in [
            "sk-synthetic-private-key-12345678",
            "znt-synthetic-pool-key-12345678",
            "ghp_synthetic_private_token_12345678",
            "eyJzeW50aGV0aWMifQ.payload.signature",
        ] {
            assert_eq!(safe_code(value), REDACTED);
        }
        assert_eq!(
            safe_code("source_protocol_invalid"),
            "source_protocol_invalid"
        );
        assert_eq!(
            safe_code("subscription_http_status"),
            "subscription_http_status"
        );
    }

    #[test]
    fn sign_in_reports_keep_the_closed_codes_and_route_not_identity_strings() {
        for code in [
            "account_deactivated",
            "deactivated_workspace",
            "invalid_grant",
        ] {
            assert_eq!(safe_code(code), code);
        }
        for label in [
            "oauth-sign-in-page",
            "siwc-token-renewal",
            "bps-token-renewal",
            "codex-token-renewal",
            "configured_proxy",
            "direct",
            "proxy_auth",
            "before_callback",
            "provider_response",
        ] {
            assert_eq!(safe_detail(label), label);
        }
        for value in [
            "account_12345678",
            "proxy_private-123456",
            "user@example.test",
        ] {
            assert!(safe_detail(value).contains(REDACTED));
        }
    }

    #[test]
    fn subscription_trace_metadata_keeps_validated_ray_ids_without_exposing_bearers() {
        assert_eq!(safe_detail("0123456789abcdef-FRA"), "0123456789abcdef-FRA");
        assert!(
            !safe_detail("Bearer synthetic-private-credential")
                .contains("synthetic-private-credential")
        );
    }
}
