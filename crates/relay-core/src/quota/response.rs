//! Rate headers describe this response. They may cover a team, a project or
//! several models; they are never subscription balances or authority to spend.
use super::QuotaOrigin;
use crate::single_header;
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseRateWindow {
    pub limit: u64,
    pub remaining: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseWindowStatus {
    Allowed,
    AllowedWarning,
    Rejected,
}

/// A provider-reported utilization fraction, not a remaining token count.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseUsageWindow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_basis_points: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ResponseWindowStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseRateLimits {
    pub origin: QuotaOrigin,
    pub observed_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requests: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_tokens: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_input_tokens: Option<ResponseRateWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_output_tokens: Option<ResponseRateWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<ResponseUsageWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<ResponseUsageWindow>,
}

impl ResponseRateLimits {
    pub(crate) fn read(url: &Url, headers: &HeaderMap, now: u64) -> Option<Self> {
        if url.scheme() != "https"
            || url.port().is_some()
            || url.cannot_be_a_base()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let path = url.path();
        let mut sample = Self {
            origin: QuotaOrigin::ResponseHeaders,
            observed_at_ms: now,
            requests: None,
            tokens: None,
            project_tokens: None,
            input_tokens: None,
            output_tokens: None,
            priority_input_tokens: None,
            priority_output_tokens: None,
            five_hour: None,
            seven_day: None,
        };
        let window = |limit, remaining, reset_at_ms| {
            let limit = count(headers, limit)?;
            let remaining = count(headers, remaining)?;
            (limit > 0 && remaining <= limit).then_some(ResponseRateWindow {
                limit,
                remaining,
                reset_at_ms,
            })
        };
        match (url.host_str()?, path) {
            ("api.openai.com" | "api.meta.ai", "/v1/responses" | "/v1/chat/completions")
            | ("api.meta.ai", "/v1/messages") => {
                let openai = url.host_str() == Some("api.openai.com");
                let reset = |name| {
                    if !openai {
                        return None;
                    }
                    now.checked_add(duration_ms(single_header(headers, name)?.to_str().ok()?)?)
                };
                sample.requests = window(
                    "x-ratelimit-limit-requests",
                    "x-ratelimit-remaining-requests",
                    reset("x-ratelimit-reset-requests"),
                );
                sample.tokens = window(
                    "x-ratelimit-limit-tokens",
                    "x-ratelimit-remaining-tokens",
                    reset("x-ratelimit-reset-tokens"),
                );
                if openai {
                    sample.project_tokens = window(
                        "x-ratelimit-limit-project-tokens",
                        "x-ratelimit-remaining-project-tokens",
                        reset("x-ratelimit-reset-project-tokens"),
                    );
                }
            }
            ("api.anthropic.com", "/v1/messages") => {
                macro_rules! rate {
                    ($name:literal) => {
                        window(
                            concat!($name, "-limit"),
                            concat!($name, "-remaining"),
                            single_header(headers, concat!($name, "-reset"))
                                .and_then(|v| v.to_str().ok())
                                .filter(|v| v.len() <= 64)
                                .and_then(crate::unix_time_ms_from_rfc3339),
                        )
                    };
                }
                sample.requests = rate!("anthropic-ratelimit-requests");
                sample.tokens = rate!("anthropic-ratelimit-tokens");
                sample.input_tokens = rate!("anthropic-ratelimit-input-tokens");
                sample.output_tokens = rate!("anthropic-ratelimit-output-tokens");
                sample.priority_input_tokens = rate!("anthropic-priority-input-tokens");
                sample.priority_output_tokens = rate!("anthropic-priority-output-tokens");
                // Never mix model-specific, overage or general status headers
                // with the two independent windows.
                macro_rules! unified {
                    ($window:literal, $hours:expr) => {
                        usage_window(
                            headers,
                            now,
                            $hours,
                            [
                                concat!("anthropic-ratelimit-unified-", $window, "-status"),
                                concat!("anthropic-ratelimit-unified-", $window, "-utilization"),
                                concat!("anthropic-ratelimit-unified-", $window, "-reset"),
                            ],
                        )
                    };
                }
                sample.five_hour = unified!("5h", 5);
                sample.seven_day = unified!("7d", 7 * 24);
            }
            _ => return None,
        }
        if sample.five_hour.is_none() && sample.seven_day.is_none() {
            sample.windows().next()?;
        }
        Some(sample)
    }

    fn windows(&self) -> impl Iterator<Item = ResponseRateWindow> {
        [
            self.requests,
            self.tokens,
            self.project_tokens,
            self.input_tokens,
            self.output_tokens,
            self.priority_input_tokens,
            self.priority_output_tokens,
        ]
        .into_iter()
        .flatten()
    }

    /// Token counters can be rounded. This does not establish exhaustion.
    pub fn reports_zero(&self) -> bool {
        self.windows().any(|window| window.remaining == 0)
    }

    pub(crate) fn counter_zero(&self) -> Option<bool> {
        self.windows().next().map(|_| self.reports_zero())
    }
}

fn usage_window(
    headers: &HeaderMap,
    now: u64,
    hours: u64,
    [status, utilization, reset]: [&str; 3],
) -> Option<ResponseUsageWindow> {
    let header = |name| single_header(headers, name)?.to_str().ok();
    let status = match header(status) {
        Some("allowed") => Some(ResponseWindowStatus::Allowed),
        Some("allowed_warning") => Some(ResponseWindowStatus::AllowedWarning),
        Some("rejected") => Some(ResponseWindowStatus::Rejected),
        _ => None,
    };
    let used_basis_points = header(utilization).and_then(fraction_bps);
    if used_basis_points.is_none() && status.is_none() {
        return None;
    }
    let reset_at_ms = header(reset)
        .filter(|s| s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .and_then(|s| s.checked_mul(1000))
        .filter(|&t| t > now && t - now <= hours * 3_600_000 + 60_000);
    Some(ResponseUsageWindow {
        used_basis_points,
        status,
        reset_at_ms,
    })
}

// Round decimal fractions for display only. Do not interpret percentages,
// exponents, special floats or concatenated headers as a fraction.
fn fraction_bps(text: &str) -> Option<u16> {
    match text {
        "0" => return Some(0),
        "1" => return Some(10_000),
        _ => {}
    }
    let (whole, digits) = text.split_once('.')?;
    if !(1..=16).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if whole == "1" && digits.bytes().all(|b| b == b'0') {
        return Some(10_000);
    }
    (whole == "0").then_some(())?;
    let scaled = digits
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(5)
        .fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
    u16::try_from((scaled + 5) / 10).ok()
}

fn count(headers: &HeaderMap, name: &str) -> Option<u64> {
    let text = single_header(headers, name)?.to_str().ok()?;
    if text.len() > 16 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&v| v <= 9_007_199_254_740_991)
}

// Only unambiguous whole-unit reset durations, in descending order.
fn duration_ms(mut text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 48 {
        return None;
    }
    let mut total = 0u64;
    let mut previous = u64::MAX;
    while !text.is_empty() {
        let digits = text.find(|c: char| !c.is_ascii_digit())?;
        let value = text[..digits].parse::<u64>().ok()?;
        let (scale, rest) = [("h", 3_600_000), ("ms", 1), ("m", 60_000), ("s", 1_000)]
            .into_iter()
            .find_map(|(unit, scale)| text[digits..].strip_prefix(unit).map(|s| (scale, s)))?;
        if scale >= previous {
            return None;
        }
        total = total.checked_add(value.checked_mul(scale)?)?;
        previous = scale;
        text = rest;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn unified_windows_are_scoped_independent_and_never_a_balance() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("anthropic-ratelimit-unified-5h-utilization", "0.99999"),
            ("anthropic-ratelimit-unified-5h-status", "allowed_warning"),
            ("anthropic-ratelimit-unified-5h-reset", "18000"),
            ("anthropic-ratelimit-unified-7d-utilization", "0.02475"),
            ("anthropic-ratelimit-unified-7d-status", "rejected"),
            ("anthropic-ratelimit-unified-7d-reset", "640000"),
            ("anthropic-ratelimit-unified-7d_oi-utilization", "1"),
            ("anthropic-ratelimit-unified-overage-status", "private"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        let url = Url::parse("https://api.anthropic.com/v1/messages?beta=true").unwrap();
        let sample = ResponseRateLimits::read(&url, &headers, 1_000).unwrap();
        assert_eq!(
            sample.five_hour,
            Some(ResponseUsageWindow {
                used_basis_points: Some(10_000),
                status: Some(ResponseWindowStatus::AllowedWarning),
                reset_at_ms: Some(18_000_000),
            })
        );
        assert_eq!(
            sample.seven_day,
            Some(ResponseUsageWindow {
                used_basis_points: Some(248),
                status: Some(ResponseWindowStatus::Rejected),
                reset_at_ms: None,
            })
        );
        assert!(!sample.reports_zero());
        assert_eq!(sample.counter_zero(), None);
        let mut saved = serde_json::to_value(sample).unwrap();
        assert!(!saved.to_string().contains("private"));
        for name in ["fiveHour", "sevenDay"] {
            saved.as_object_mut().unwrap().remove(name);
        }
        assert!(
            serde_json::from_value::<ResponseRateLimits>(saved)
                .unwrap()
                .five_hour
                .is_none()
        );
        for origin in [
            "https://proxy.test/v1/messages",
            "https://api.meta.ai/v1/messages",
            "https://api.anthropic.com/v1/messages/count_tokens",
        ] {
            assert!(
                ResponseRateLimits::read(&Url::parse(origin).unwrap(), &headers, 1_000).is_none()
            );
        }
        headers.append(
            "anthropic-ratelimit-unified-5h-utilization",
            HeaderValue::from_static("0"),
        );
        let partial = ResponseRateLimits::read(&url, &headers, 18_000_000).unwrap();
        assert_eq!(partial.five_hour.unwrap().used_basis_points, None);
        assert_eq!(partial.five_hour.unwrap().reset_at_ms, None);
    }

    #[test]
    fn reset_and_unrelated_status_do_not_manufacture_usage() {
        let url = Url::parse("https://api.anthropic.com/v1/messages").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "anthropic-ratelimit-unified-5h-reset",
            HeaderValue::from_static("600"),
        );
        headers.insert(
            "anthropic-ratelimit-unified-status",
            HeaderValue::from_static("rejected"),
        );
        headers.insert(
            "anthropic-ratelimit-unified-7d_oi-utilization",
            HeaderValue::from_static("1"),
        );
        for value in [
            "",
            "1.01",
            "-0.1",
            "NaN",
            "90",
            "0.2,0.5",
            "0.1e0",
            "1.0000001",
        ] {
            headers.insert(
                "anthropic-ratelimit-unified-5h-utilization",
                HeaderValue::from_static(value),
            );
            assert!(ResponseRateLimits::read(&url, &headers, 1_000).is_none());
        }
        for (value, expected) in [("0", 0), ("0.1", 1000), ("1.000", 10000), ("1", 10000)] {
            assert_eq!(fraction_bps(value), Some(expected));
        }
    }

    #[test]
    fn response_counters_are_not_interchangeable_between_api_origins() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("x-ratelimit-limit-requests", "70"),
            ("x-ratelimit-remaining-requests", "0"),
            ("x-ratelimit-reset-requests", "6m0s"),
            ("x-ratelimit-limit-project-tokens", "456"),
            ("x-ratelimit-remaining-project-tokens", "123"),
            ("x-ratelimit-reset-project-tokens", "10ms"),
            ("anthropic-ratelimit-input-tokens-limit", "10000"),
            ("anthropic-ratelimit-input-tokens-remaining", "2000"),
            (
                "anthropic-ratelimit-input-tokens-reset",
                "2026-01-01T00:00:00Z",
            ),
            ("anthropic-workspace-id", "private-workspace"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        let read = |url: &str| ResponseRateLimits::read(&Url::parse(url).unwrap(), &headers, 10);
        let api = read("https://api.openai.com/v1/chat/completions").unwrap();
        assert_eq!(api.requests.unwrap().reset_at_ms, Some(360_010));
        assert_eq!(api.project_tokens.unwrap().reset_at_ms, Some(20));
        assert!(api.reports_zero() && api.input_tokens.is_none());
        let meta = read("https://api.meta.ai/v1/messages").unwrap();
        assert_eq!(meta.requests.unwrap().reset_at_ms, None);
        assert!(meta.project_tokens.is_none() && meta.input_tokens.is_none());
        let messages = read("https://api.anthropic.com/v1/messages?beta=true").unwrap();
        assert_eq!(
            messages.input_tokens.unwrap().reset_at_ms,
            Some(1_767_225_600_000)
        );
        assert!(messages.requests.is_none() && !messages.reports_zero());
        assert!(
            !serde_json::to_string(&messages)
                .unwrap()
                .contains("private-workspace")
        );
        for url in [
            "https://api.meta.ai.invalid/v1/messages",
            "https://api.openai.com:8443/v1/responses",
            "http://api.openai.com/v1/responses",
            "https://api.openai.com/custom/v1/responses",
            "https://api.anthropic.com/v1/responses",
            "https://openrouter.ai/api/v1/responses",
        ] {
            assert!(read(url).is_none());
        }
    }

    #[test]
    fn ambiguous_pairs_are_not_zero_and_partial_windows_stay_independent() {
        let url = Url::parse("https://api.openai.com/v1/responses").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-limit-requests", HeaderValue::from_static("10"));
        for value in ["", "11", "+1", "-1", "1,2", "9007199254740992", "private"] {
            headers.insert(
                "x-ratelimit-remaining-requests",
                HeaderValue::from_static(value),
            );
            assert!(ResponseRateLimits::read(&url, &headers, 10).is_none());
        }
        headers.append(
            "x-ratelimit-remaining-requests",
            HeaderValue::from_static("0"),
        );
        headers.insert("x-ratelimit-limit-tokens", HeaderValue::from_static("200"));
        headers.insert(
            "x-ratelimit-remaining-tokens",
            HeaderValue::from_static("190"),
        );
        headers.insert("x-ratelimit-reset-tokens", HeaderValue::from_static("3s1s"));
        let limits = ResponseRateLimits::read(&url, &headers, 10).unwrap();
        assert!(limits.requests.is_none() && !limits.reports_zero());
        assert_eq!(limits.tokens.unwrap().reset_at_ms, None);
        for invalid in [
            "",
            "1000",
            "1s1m",
            "1.2m",
            "2s3s",
            "1s,",
            "18446744073709551615h",
        ] {
            assert_eq!(duration_ms(invalid), None);
        }
    }
}
