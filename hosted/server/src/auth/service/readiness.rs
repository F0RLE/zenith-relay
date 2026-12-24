use super::*;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

#[derive(Deserialize)]
struct Facts {
    mode: String,
    revision: i64,
    observed_at_ms: i64,
    runtime_workspace: bool,
    scope_checked_at_ms: Option<i64>,
    scope_valid_until_ms: Option<i64>,
    scope_binding_matches: bool,
    offer_published: bool,
    sandbox_checkout: bool,
}

#[derive(Serialize)]
struct Check {
    check_id: &'static str,
    status: &'static str,
    reason_code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    valid_until_ms: Option<i64>,
}

impl Check {
    fn new(check_id: &'static str, status: &'static str, reason_code: &'static str) -> Self {
        Self {
            check_id,
            status,
            reason_code,
            checked_at_ms: None,
            valid_until_ms: None,
        }
    }

    fn observed(check_id: &'static str, reason_code: &'static str, stamp: i64) -> Self {
        Self {
            checked_at_ms: Some(stamp),
            ..Self::new(check_id, "passed", reason_code)
        }
    }
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    headers: HeaderMap,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let customer = s.customer.as_ref();
    let Json(facts): Json<Facts> = owner
        .fetch_scalar(
            db::current_installation_query!(closed
                "(SELECT to_jsonb(f) FROM relay_hosted.owner_readiness_facts($1,$4,$5,$6) f)"
            ),
            |query| {
                query
                    .bind(customer.map(|c| c.provider_id()))
                    .bind(customer.map(|c| c.binding()))
            },
        )
        .await?;
    let stamp = facts.observed_at_ms;
    if facts.runtime_workspace {
        return Ok(http::success(json!({
            "mode": facts.mode,
            "revision": facts.revision.to_string(),
            "schema_version": db::schema_version(),
            "observed_at_ms": stamp,
            "identity_configured": customer.is_some(),
            "runtime_workspace": true,
            "checks": [],
        })));
    }
    let mut scope = if customer.is_none() {
        Check::new("test_access", "not_configured", "identity_missing")
    } else if !facts.scope_binding_matches {
        Check::new("test_access", "pending", "test_access_needed")
    } else if facts.scope_valid_until_ms.is_some_and(|end| end <= stamp) {
        Check::new("test_access", "expired", "test_access_expired")
    } else {
        Check::new("test_access", "passed", "test_access_approved")
    };
    if matches!(scope.status, "passed" | "expired") {
        scope.checked_at_ms = facts.scope_checked_at_ms;
        scope.valid_until_ms = facts.scope_valid_until_ms;
    }
    let edge = if s.origin.starts_with("https://") {
        Check::new("public_entry", "pending", "edge_unverified")
    } else {
        Check::new("public_entry", "not_configured", "public_https_missing")
    };
    Ok(http::success(json!({
        "mode": facts.mode,
        "revision": facts.revision.to_string(),
        "schema_version": db::schema_version(),
        "observed_at_ms": stamp,
        "identity_configured": customer.is_some(),
        "checks": [
            Check::observed("database", "schema_matches", stamp),
            Check::observed("owner", "owner_session_verified", stamp),
            scope,
            edge,
            Check::new("capacity", "pending", if facts.offer_published { "test_offer_only" } else { "offer_needed" }),
            Check::new("payments", "pending", if facts.sandbox_checkout { "sandbox_only" } else { "merchant_needed" }),
            Check::new("protection", "pending", "limits_unverified"),
            Check::new("recovery", "pending", "restore_unverified"),
            Check::new("funded_journey", "pending", "journey_unverified"),
        ]
    })))
}
