use crate::error_codes::{self, ProviderLimit};
use serde_json::Value;

pub(crate) const MAX_RATE_LIMIT_RETRY_HINT_MS: u64 = 7 * 24 * 60 * 60_000;

/// Quota and retry permissions cannot fall through an explicitly null or
/// malformed primary error to another envelope.
pub(crate) fn primary_error_envelope(payload: &Value) -> &Value {
    ["/error", "/response/error", "/body/error"]
        .into_iter()
        .find_map(|path| payload.pointer(path))
        .unwrap_or(payload)
}

fn request_error_codes(error_payload: &Value) -> impl Iterator<Item = &str> {
    [
        "/code",
        "/error_code",
        "/error/code",
        "/detail/code",
        "/body/code",
        "/body/error/code",
        "/response/code",
        "/response/error/code",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path).and_then(Value::as_str))
}

pub(crate) fn turn_rate_limited(error_payload: &Value) -> bool {
    request_error_codes(error_payload)
        .any(|code| code.eq_ignore_ascii_case("turn_rate_limit_exceeded"))
}

pub(crate) fn session_budget_exceeded(error_payload: &Value) -> bool {
    request_error_codes(error_payload).next() == Some("budget_reached")
}

pub(crate) fn exhausted_balance(code: &str) -> bool {
    matches!(
        code,
        "insufficient_balance" | "admission_insufficient_balance" | "credit_balance_exhausted"
    )
}

/// Exact admission codes shared by throttles and service errors.
pub(crate) fn admission_category(code: &str) -> Option<&'static str> {
    Some(match code {
        "upstream_capacity_exhausted" | "model_capacity_exhausted" | "model_at_capacity" => {
            error_codes::UPSTREAM_MODEL_CAPACITY
        }
        "overloaded_error" | "server_is_overloaded" | "server_overloaded" => {
            error_codes::UPSTREAM_OVERLOADED
        }
        code if exhausted_balance(code) => error_codes::UPSTREAM_INSUFFICIENT_BALANCE,
        "insufficient_quota" | "usage_limit_reached" | "quota_exhausted" => {
            error_codes::UPSTREAM_QUOTA_EXHAUSTED
        }
        "upstream_rate_limited"
        | "rate_limit_reached"
        | "rate_limit_exceeded"
        | "rate_limit_error"
        | "slow_down" => error_codes::UPSTREAM_RATE_LIMITED,
        "turn_rate_limit_exceeded" | error_codes::UPSTREAM_TURN_RATE_LIMITED => {
            error_codes::UPSTREAM_TURN_RATE_LIMITED
        }
        "websocket_connection_limit_reached" => error_codes::UPSTREAM_WEBSOCKET_CONNECTION_LIMIT,
        "usage_not_included" => error_codes::UPSTREAM_USAGE_NOT_INCLUDED,
        _ => return None,
    })
}

/// Use the same discriminator for classification and cooldown scope.
/// An explicit but malformed code must not borrow another field's meaning.
pub(crate) fn limit_code(error: &Value) -> Option<&str> {
    error.get("code").or_else(|| error.get("type"))?.as_str()
}

/// Only for a 429 or a terminal error without an HTTP status. A message
/// mentioning a budget, a day, or a quota is not a reset policy.
pub(crate) fn limit_category(payload: &Value) -> Option<&'static str> {
    let error = primary_error_envelope(payload);
    if error["status"] == "RESOURCE_EXHAUSTED" {
        if error.get("code").is_some_and(|code| code != 429) {
            return None;
        }
        let daily = rpc_details(error, "type.googleapis.com/google.rpc.QuotaFailure")
            .filter_map(|detail| detail["violations"].as_array())
            .flatten()
            .filter_map(|violation| violation["quotaId"].as_str())
            .any(|id| {
                id.starts_with("Generate")
                    && id.split_once("PerDay").is_some_and(|(_, suffix)| {
                        suffix.is_empty() || suffix.starts_with("Per") || suffix.starts_with('-')
                    })
            });
        return Some(if daily {
            error_codes::UPSTREAM_DAILY_QUOTA
        } else {
            // RESOURCE_EXHAUSTED also covers minute limits. Do not infer a
            // subscription outage from Google's generic "quota exceeded".
            error_codes::UPSTREAM_RATE_LIMITED
        });
    }
    // Legacy quota and Messages envelopes may use `code: null`. This is
    // diagnostic evidence only, never a transient retry permission.
    if error["code"].is_null() {
        match error["type"].as_str() {
            Some("insufficient_quota") => return Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED),
            Some("rate_limit_error") => {
                let detail = error.pointer("/details/error_code").and_then(Value::as_str);
                return Some(match detail.and_then(ProviderLimit::from_code) {
                    Some(limit @ (ProviderLimit::Tier | ProviderLimit::Contract)) => {
                        limit.category()
                    }
                    _ => error_codes::UPSTREAM_RATE_LIMITED,
                });
            }
            None | Some("error") if error.get("code").is_none() && turn_rate_limited(error) => {
                return Some(error_codes::UPSTREAM_TURN_RATE_LIMITED);
            }
            _ => {}
        }
    }
    let code = limit_code(error)?;
    match code {
        "usage_limit_exceeded" | "billing_hard_limit_reached" => {
            Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED)
        }
        "credits_exhausted" => Some(error_codes::UPSTREAM_INSUFFICIENT_BALANCE),
        // A relayed capacity code must not mask the explicit quota type.
        "upstream_capacity_exhausted" if error["type"] == "insufficient_quota" => {
            Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED)
        }
        "too_many_requests" => Some(error_codes::UPSTREAM_RATE_LIMITED),
        _ => admission_category(code).or_else(|| {
            ProviderLimit::from_code(error.get("code")?.as_str()?).map(ProviderLimit::category)
        }),
    }
}

fn rpc_details<'a>(error: &'a Value, kind: &'static str) -> impl Iterator<Item = &'a Value> {
    error["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |detail| detail["@type"] == kind)
}

pub(crate) fn google_retry_ms(payload: &Value) -> Option<u64> {
    let error = primary_error_envelope(payload);
    if error["status"] != "RESOURCE_EXHAUSTED" || error["code"] != 429 {
        return None;
    }
    rpc_details(error, "type.googleapis.com/google.rpc.RetryInfo")
        .filter_map(|detail| duration_ms(detail["retryDelay"].as_str()?))
        .max()
}

fn duration_ms(value: &str) -> Option<u64> {
    let value = value.strip_suffix('s')?;
    let (whole, fraction) = value.split_once('.').unwrap_or((value, "0"));
    if fraction.is_empty()
        || fraction.len() > 9
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let nanos = fraction.parse::<u64>().ok()? * 10u64.pow(9 - fraction.len() as u32);
    let ms = whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1_000)?
        .checked_add(nanos.div_ceil(1_000_000))?;
    (ms > 0).then_some(ms.min(MAX_RATE_LIMIT_RETRY_HINT_MS))
}
