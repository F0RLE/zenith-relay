use super::{ResetCredit, ResetCreditsSnapshot};
use serde_json::{Map, Value};

pub fn parse_snapshot(reset_credits_response: &Value) -> ResetCreditsSnapshot {
    parse_inventory(reset_credits_response, chrono::Utc::now().timestamp()).unwrap_or_default()
}

pub(in crate::providers::chatgpt) fn summary_available_count(summary: &Value) -> Option<u32> {
    reported_count(summary.as_object()?).ok().flatten()
}

#[derive(Debug)]
struct InvalidInventory;

fn parse_inventory(
    reset_credits_response: &Value,
    now: i64,
) -> Result<ResetCreditsSnapshot, InvalidInventory> {
    let mut explicit_count = None;
    let mut credits = Vec::new();
    collect_inventory(reset_credits_response, &mut explicit_count, &mut credits)?;
    credits.retain(is_codex_credit);
    let available = credits
        .iter()
        .filter(|credit| is_credit_available(credit, now));
    let available_count = explicit_count.or_else(|| u32::try_from(available.clone().count()).ok());
    let next_expires_at = available_count
        .filter(|count| *count > 0)
        .and_then(|_| available.filter_map(|credit| credit.expires_at).min());
    Ok(ResetCreditsSnapshot {
        available_count,
        credits,
        next_expires_at,
    })
}

pub fn is_codex_credit(credit: &ResetCredit) -> bool {
    credit
        .reset_type
        .as_deref()
        .is_none_or(|reset_type| reset_type.eq_ignore_ascii_case("codex_rate_limits"))
}

fn collect_inventory(
    snapshot_value: &Value,
    explicit_count: &mut Option<u32>,
    credits: &mut Vec<ResetCredit>,
) -> Result<(), InvalidInventory> {
    match snapshot_value {
        Value::Array(reset_credit_entries) => {
            for entry in reset_credit_entries {
                let fields = entry.as_object().ok_or(InvalidInventory)?;
                credits.push(parse_credit(fields)?.ok_or(InvalidInventory)?);
            }
        }
        Value::Object(snapshot_object) => {
            let count = reported_count(snapshot_object)?;
            if let Some(count) = count {
                if explicit_count.is_some_and(|reported| reported != count) {
                    return Err(InvalidInventory);
                }
                *explicit_count = Some(count);
            }
            let mut nested = false;
            for key in ["credits", "rate_limit_reset_credits", "items", "data"] {
                if let Some(child) = snapshot_object.get(key).filter(|child| !child.is_null()) {
                    nested = true;
                    collect_inventory(child, explicit_count, credits)?;
                }
            }
            if !nested {
                if let Some(credit) = parse_credit(snapshot_object)? {
                    credits.push(credit);
                } else if count.is_none() {
                    // An unrecognized object is not an explicitly empty inventory.
                    return Err(InvalidInventory);
                }
            }
        }
        _ => return Err(InvalidInventory),
    }
    Ok(())
}

fn reported_count(snapshot_object: &Map<String, Value>) -> Result<Option<u32>, InvalidInventory> {
    optional_field(
        snapshot_object,
        &["available_count", "availableCount"],
        |value| {
            value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .or_else(|| value.as_str()?.trim().parse().ok())
        },
    )
}

fn parse_credit(
    credit_object: &Map<String, Value>,
) -> Result<Option<ResetCredit>, InvalidInventory> {
    let credit = ResetCredit {
        status: optional_field(credit_object, &["status", "state"], parse_label)?,
        reset_type: optional_field(
            credit_object,
            &["type", "reset_type", "resetType"],
            parse_label,
        )?,
        granted_at: optional_field(
            credit_object,
            &["granted_at", "created_at", "grantedAt"],
            parse_timestamp,
        )
        .ok()
        .flatten(),
        expires_at: optional_field(
            credit_object,
            &["expires_at", "expire_at", "expiresAt"],
            parse_timestamp,
        )?,
        redeemed_at: optional_field(
            credit_object,
            &["redeemed_at", "used_at", "consumed_at", "redeemedAt"],
            parse_timestamp,
        )?,
    };
    Ok((credit.status.is_some()
        || credit.expires_at.is_some()
        || credit.redeemed_at.is_some()
        || !is_codex_credit(&credit))
    .then_some(credit))
}

fn optional_field<T: Eq>(
    object: &Map<String, Value>,
    keys: &[&str],
    parse: impl Fn(&Value) -> Option<T>,
) -> Result<Option<T>, InvalidInventory> {
    let mut result = None;
    for value in keys
        .iter()
        .filter_map(|key| object.get(*key))
        .filter(|value| !value.is_null())
    {
        let parsed = parse(value).ok_or(InvalidInventory)?;
        if result.as_ref().is_some_and(|previous| previous != &parsed) {
            return Err(InvalidInventory);
        }
        result = Some(parsed);
    }
    Ok(result)
}

fn parse_label(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_ascii_lowercase())
}

fn parse_timestamp(timestamp_json: &Value) -> Option<i64> {
    if let Some(number) = timestamp_json.as_i64() {
        return Some(normalize_timestamp(number));
    }
    let text = timestamp_json.as_str()?.trim();
    if let Ok(number) = text.parse::<i64>() {
        return Some(normalize_timestamp(number));
    }
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|date| date.timestamp())
}

fn normalize_timestamp(timestamp_value: i64) -> i64 {
    if timestamp_value > 1_000_000_000_000 {
        timestamp_value / 1_000
    } else {
        timestamp_value
    }
}

fn is_credit_available(credit: &ResetCredit, now: i64) -> bool {
    credit.redeemed_at.is_none()
        && match credit.status.as_deref() {
            Some("available") => credit.expires_at.is_none_or(|expires_at| expires_at > now),
            None => credit.expires_at.is_some_and(|expires_at| expires_at > now),
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_count_only_responses_and_explicit_empty_inventories() {
        for (payload, expected) in [
            (
                json!({"available_count": 2, "availableCount": "2"}),
                Some(2),
            ),
            (
                json!({"data": {"availableCount": 1}, "credits": null}),
                Some(1),
            ),
            (json!({"credits": []}), Some(0)),
            (json!({"availableCount": 0}), Some(0)),
            (json!({"id": "fixture"}), None),
        ] {
            let snapshot = parse_snapshot(&payload);
            assert_eq!(snapshot.available_count, expected, "{payload}");
            assert_eq!(snapshot.next_expires_at, None);
        }
    }

    #[test]
    fn counts_only_unexpired_and_unredeemed_credits() {
        let payload = json!({
            "items": [
                {"expires_at": 1_800_000_002, "expiresAt": "1800000002000"},
                {"status": "AVAILABLE"},
                {"status": "available", "expires_at": 1_800_000_000},
                {"status": "available", "redeemed_at": 1_799_999_999},
                {"redeemed_at": 1_799_999_999, "expires_at": 1_800_000_003}
            ]
        });
        let snapshot = parse_inventory(&payload, 1_800_000_000).unwrap();
        assert_eq!(snapshot.available_count, Some(2));
        assert_eq!(snapshot.next_expires_at, Some(1_800_000_002));
    }
}
