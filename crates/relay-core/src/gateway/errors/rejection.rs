use super::RateLimitBodyHint;
use crate::usage::UpstreamErrorDetails;
use serde_json::Value;
use std::{borrow::Cow, cell::OnceCell, time::SystemTime};

/// One upstream body shared by classification, retry evidence and telemetry.
/// Ordinary JSON is useful for diagnostics, but does not prove unique fields.
pub(in crate::gateway) struct RejectionBody<'a> {
    bytes: Option<&'a [u8]>,
    json: Option<Cow<'a, Value>>,
    strict: OnceCell<bool>,
    hint: OnceCell<RateLimitBodyHint>,
}

impl<'a> RejectionBody<'a> {
    pub(in crate::gateway) fn new(bytes: &'a [u8]) -> Self {
        Self::from_optional(Some(bytes))
    }

    pub(in crate::gateway) fn from_optional(bytes: Option<&'a [u8]>) -> Self {
        Self {
            bytes,
            json: bytes
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .map(Cow::Owned),
            strict: OnceCell::new(),
            hint: OnceCell::new(),
        }
    }

    /// Reuse the JSON decoded from these exact bytes by a buffered reader.
    pub(in crate::gateway) fn from_json(bytes: &'a [u8], json: &'a Value) -> Self {
        Self {
            bytes: Some(bytes),
            json: Some(Cow::Borrowed(json)),
            strict: OnceCell::new(),
            hint: OnceCell::new(),
        }
    }

    pub(in crate::gateway) fn bytes(&self) -> &'a [u8] {
        self.bytes.unwrap_or_default()
    }

    pub(in crate::gateway) fn is_present(&self) -> bool {
        self.bytes.is_some()
    }

    pub(in crate::gateway) fn json(&self) -> Option<&Value> {
        self.json.as_deref()
    }

    pub(super) fn strict_json(&self) -> Option<&Value> {
        self.json().filter(|_| {
            *self
                .strict
                .get_or_init(|| crate::strict_json::validate_slice(self.bytes()).is_ok())
        })
    }

    pub(in crate::gateway) fn retry_hint(&self) -> RateLimitBodyHint {
        self.retry_hint_at(SystemTime::now())
    }

    pub(super) fn retry_hint_at(&self, observed: SystemTime) -> RateLimitBodyHint {
        // Client advice and route settlement use the same observation.
        *self.hint.get_or_init(|| {
            self.strict_json()
                .map(|value| super::rate_limit_body_hint_value(value, observed))
                .unwrap_or_default()
        })
    }

    pub(in crate::gateway) fn error_details(&self, status: Option<u16>) -> UpstreamErrorDetails {
        UpstreamErrorDetails::from_decoded_body(status, self.bytes(), self.json())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn body_retry_clock_is_not_renewed_when_shared_with_settlement() {
        let body = RejectionBody::new(br#"{"error":{"retry_after":30}}"#);
        let observed = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let hint = body.retry_hint_at(observed);
        assert_eq!(
            hint.retry_clock_for_account(true).unwrap().not_before_ms,
            1_700_000_030_000
        );
        assert_eq!(body.retry_hint_at(observed + Duration::from_secs(10)), hint);
    }

    #[test]
    fn diagnostic_json_does_not_grant_retry_evidence_for_duplicate_fields() {
        let body = RejectionBody::new(
            br#"{"error":{"message":"Synthetic limit","retry_after":1,"retry_after":9}}"#,
        );
        assert_eq!(
            body.error_details(Some(429)).message.as_deref(),
            Some("Synthetic limit")
        );
        assert_eq!(body.retry_hint(), RateLimitBodyHint::default());
    }

    #[test]
    fn decoded_oversized_envelopes_still_obey_the_diagnostic_limit() {
        let bytes = format!(
            r#"{{"error":{{"message":"Synthetic error"}},"padding":"{}"}}"#,
            "x".repeat(65 * 1024)
        );
        let body = RejectionBody::new(bytes.as_bytes());
        assert!(body.json().is_some());
        let details = body.error_details(Some(502));
        assert_eq!(details.http_status, Some(502));
        assert!(details.truncated);
        assert!(details.message.is_none());
    }
}
