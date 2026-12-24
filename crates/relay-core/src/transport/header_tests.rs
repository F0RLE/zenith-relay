use super::*;
use crate::WireApi;
use reqwest::header::{HeaderMap, HeaderValue};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

#[test]
fn singleton_reads_preserve_opaque_bytes_and_reject_even_identical_duplicates() {
    let mut headers = HeaderMap::new();
    assert!(single_header(&headers, "x-synthetic").is_none());
    let value = HeaderValue::from_bytes(b"opaque=\x80").unwrap();
    headers.append("x-synthetic", value.clone());
    assert_eq!(single_header(&headers, "x-synthetic"), Some(&value));
    headers.append("x-synthetic", value);
    assert!(single_header(&headers, "x-synthetic").is_none());
}

#[test]
fn inference_key_header_policy_keeps_wire_specific_alternatives() {
    for (wire, hosted, local) in [
        (
            WireApi::Responses,
            [true, false, false],
            [true, false, false],
        ),
        (
            WireApi::ChatCompletions,
            [true, false, false],
            [true, false, false],
        ),
        (WireApi::Messages, [true, true, false], [true, true, false]),
        (WireApi::Gemini, [false, false, true], [true, false, true]),
        (
            WireApi::GeminiInteractions,
            [false, false, true],
            [true, false, true],
        ),
    ] {
        let policy = InferenceKeyHeaders::for_protocol(wire);
        let mut headers = HeaderMap::new();
        assert_eq!(policy.read(&headers), None);
        assert_eq!(policy.read_local(&headers), None);
        for (i, (name, value)) in [
            ("authorization", "bEaReR  synthetic"),
            ("x-api-key", "synthetic"),
            ("x-goog-api-key", "synthetic"),
        ]
        .into_iter()
        .enumerate()
        {
            headers.clear();
            headers.insert(name, HeaderValue::from_static(value));
            assert_eq!(policy.read(&headers), hosted[i].then_some("synthetic"));
            assert_eq!(policy.read_local(&headers), local[i].then_some("synthetic"));
        }
    }
}

#[test]
fn only_local_ingress_allows_tabs_in_bearer_scheme_separator() {
    let policy = InferenceKeyHeaders::Bearer;
    let mut headers = HeaderMap::new();
    for value in ["Bearer\tsynthetic", "bEaReR \t synthetic"] {
        headers.insert("authorization", HeaderValue::from_static(value));
        assert_eq!(policy.read(&headers), None);
        assert_eq!(policy.read_local(&headers), Some("synthetic"));
    }
}

#[test]
fn inference_key_headers_never_select_from_ambiguous_or_hop_local_credentials() {
    let bearer = HeaderValue::from_static("Bearer synthetic");
    for (policy, name, value) in [
        (InferenceKeyHeaders::Bearer, "authorization", bearer.clone()),
        (
            InferenceKeyHeaders::Messages,
            "x-api-key",
            HeaderValue::from_static("synthetic"),
        ),
        (
            InferenceKeyHeaders::Gemini,
            "x-goog-api-key",
            HeaderValue::from_static("synthetic"),
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.append(name, value.clone());
        headers.append(name, value.clone());
        assert!(policy.read(&headers).is_none());

        headers.insert(name, value);
        let other = if name == "authorization" {
            "x-api-key"
        } else {
            "authorization"
        };
        headers.insert(other, bearer.clone());
        assert!(policy.read(&headers).is_none());

        headers.remove(other);
        headers.append("connection", HeaderValue::from_static("upgrade"));
        let mut nomination = b"\x80, ".to_vec();
        nomination.extend_from_slice(name.to_ascii_uppercase().as_bytes());
        headers.append("connection", HeaderValue::from_bytes(&nomination).unwrap());
        assert!(policy.read(&headers).is_none());
    }
}

#[test]
fn event_stream_detection_matches_the_full_media_type() {
    let mut headers = HeaderMap::new();
    assert!(!has_event_stream_content_type(&headers));
    for (value, is_sse) in [
        (b"text/event-stream".as_slice(), true),
        (b" Text/Event-Stream ; charset=utf-8", true),
        (b"text/event-stream-other", false),
        (b"text/event-stream, application/json", false),
        (b"text/event-stream; extra=\x80", false),
        (b"application/json; charset=utf-8", false),
    ] {
        headers.insert("content-type", HeaderValue::from_bytes(value).unwrap());
        assert_eq!(has_event_stream_content_type(&headers), is_sse, "{value:?}");
    }
}

#[test]
fn retry_after_uses_the_longest_valid_field_without_an_order_dependency() {
    let date = httpdate::fmt_http_date(now() + Duration::from_secs(120));
    let values = ["3", "invalid", "0", date.as_str(), "60"];
    for reverse in [false, true] {
        let mut headers = HeaderMap::new();
        let mut values = values.to_vec();
        if reverse {
            values.reverse();
        }
        for value in values {
            headers.append("retry-after", value.parse().unwrap());
        }
        assert_eq!(retry_after_ms(&headers, now()), Some(120_000));
    }
}

#[test]
fn retry_after_requires_unsigned_decimal_seconds_or_one_complete_http_date() {
    for value in ["", "+1", "-1", "1.5", "1, 120", "invalid"] {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", value.parse().unwrap());
        assert_eq!(retry_after_ms(&headers, now()), None, "{value:?}");
    }
    let mut headers = HeaderMap::new();
    headers.append("retry-after", HeaderValue::from_bytes(b"\x80").unwrap());
    headers.append("retry-after", HeaderValue::from_static(" 00017\t"));
    assert_eq!(retry_after_ms(&headers, now()), Some(17_000));

    headers.clear();
    let date = httpdate::fmt_http_date(now() + Duration::from_secs(23));
    headers.insert("retry-after", date.parse().unwrap());
    assert_eq!(retry_after_ms(&headers, now()), Some(23_000));
    headers.insert("retry-after", format!("{date}, 120").parse().unwrap());
    assert_eq!(retry_after_ms(&headers, now()), None);
}

#[test]
fn retry_after_saturates_valid_unrepresentable_delays_without_losing_the_floor() {
    for value in [
        "18446744073709551615",
        "18446744073709551616",
        "99999999999999999999999999999999999999999999999999",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", value.parse().unwrap());
        assert_eq!(retry_after_ms(&headers, now()), Some(u64::MAX));
    }
}

#[test]
fn local_retry_floor_is_separate_from_downstream_connection_header_filtering() {
    let mut headers = HeaderMap::new();
    assert_eq!(retry_after_ms(&headers, now()), None);
    headers.insert("retry-after", HeaderValue::from_static("0"));
    assert_eq!(retry_after_ms(&headers, now()), Some(0));
    headers.insert("retry-after", HeaderValue::from_static("120"));
    headers.insert("connection", HeaderValue::from_static("Retry-After"));
    assert!(is_connection_header(&headers, "retry-after"));
    assert_eq!(retry_after_ms(&headers, now()), Some(120_000));
}
