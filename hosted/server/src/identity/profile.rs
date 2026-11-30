use super::*;
use axum::extract::Request;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) fn referral_rate() -> Result<i32, &'static str> {
    match std::env::var("ZENITH_RELAY_HOSTED_REFERRAL_BPS") {
        Err(std::env::VarError::NotPresent) => Ok(0),
        Ok(v) => v
            .parse()
            .ok()
            .filter(|n| matches!(n, 0 | 500))
            .ok_or("set ZENITH_RELAY_HOSTED_REFERRAL_BPS to 0 or 500"),
        Err(_) => Err("invalid referral configuration"),
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LoginQuery {
    pub(super) review_only: bool,
    pub(super) invite: Option<Uuid>,
    pub(super) target: LoginTarget,
}

pub(super) fn login_query(query: Option<&str>) -> Option<LoginQuery> {
    let default = LoginQuery::default();
    match query {
        None => Some(default),
        Some("purpose=review") => Some(LoginQuery {
            review_only: true,
            ..default
        }),
        Some("next=keys") => Some(LoginQuery {
            target: LoginTarget::Keys,
            ..default
        }),
        Some(query) => {
            let code = query.strip_prefix("ref=")?;
            let (code, target) = match code.strip_suffix("&next=keys") {
                Some(code) => (code, LoginTarget::Keys),
                None => (code, LoginTarget::Overview),
            };
            let id = Uuid::parse_str(code).ok()?;
            (id.hyphenated().to_string() == code).then_some(LoginQuery {
                invite: Some(id),
                target,
                ..default
            })
        }
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/account/referrals", get(read))
        .route("/api/hosted/v1/account/referrals/redeem", post(redeem))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redeem {
    operation_id: Uuid,
    amount_micro_usd: String,
    method: String,
    fee_micro_usd: String,
    due_at_s: i64,
}

async fn redeem(State(s): State<App>, req: Request) -> Response {
    let auth = match credential(&s, req.headers(), true) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    let Some(body) = crate::setup::credential::<Redeem>(req).await else {
        return invalid();
    };
    let Some(amount) = http::parse_nonnegative_i64(&body.amount_micro_usd).filter(|&n| n > 0)
    else {
        return invalid();
    };
    let Some(fee) = http::parse_nonnegative_i64(&body.fee_micro_usd).filter(|&n| n < amount) else {
        return invalid();
    };
    if body.operation_id.is_nil()
        || !matches!(body.method.as_str(), "api" | "card" | "usdt")
        || (body.method == "api" && (fee != 0 || body.due_at_s != 0))
        || (body.method != "api" && body.due_at_s <= 0)
    {
        return invalid();
    }
    respond(
        auth.query_scalar(
            "SELECT relay_hosted.redeem_customer_referral($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(body.operation_id)
        .bind(amount)
        .bind(body.method)
        .bind(fee)
        .bind(body.due_at_s)
        .fetch_one(&s.pool)
        .await,
    )
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "referral_invalid",
        "Invalid referral redemption.",
    )
}

fn respond(result: sqlx::Result<String>) -> Response {
    match result.as_deref() {
        Ok("applied") => http::success(json!({"applied":true})),
        Ok("denied") => denied(),
        Ok("invalid") => invalid(),
        Ok("closed") => http::error(
            StatusCode::CONFLICT,
            "referral_closed",
            "This referral action is closed.",
        ),
        Ok("balance") => http::error(
            StatusCode::CONFLICT,
            "referral_balance",
            "Insufficient available rewards.",
        ),
        Ok("method" | "conflict") => http::error(
            StatusCode::CONFLICT,
            "referral_changed",
            "Referral terms or request changed.",
        ),
        _ => unavailable(),
    }
}

async fn read(State(s): State<App>, headers: HeaderMap) -> Response {
    let auth = match credential(&s, &headers, false) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    let Some(customer) = &s.customer else {
        return denied();
    };
    match auth
        .query_scalar::<Option<Value>>(
            "SELECT relay_hosted.read_customer_referrals($1,$2,$3,$4,$5)",
        )
        .bind(customer.referral_bps)
        .fetch_one(&s.pool)
        .await
    {
        Ok(Some(value)) => http::success(value),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitation_is_separate_from_review_and_accepts_only_an_opaque_code() {
        let id = Uuid::new_v4();
        assert_eq!(
            login_query(Some(&format!("ref={id}"))),
            Some(LoginQuery {
                invite: Some(id),
                ..LoginQuery::default()
            })
        );
        assert!(login_query(Some("purpose=review")).unwrap().review_only);
        assert_eq!(login_query(Some(&format!("ref={id}&purpose=review"))), None);
        assert_eq!(login_query(Some("ref=wrong")), None);
    }

    #[test]
    fn keys_is_the_only_optional_sign_in_target() {
        assert_eq!(login_query(None).unwrap().target.cabinet(), "/app/overview");
        assert_eq!(
            login_query(Some("next=keys")).unwrap().target.cabinet(),
            "/app/keys"
        );
        let id = Uuid::new_v4();
        let with_invite = login_query(Some(&format!("ref={id}&next=keys"))).unwrap();
        assert_eq!(with_invite.invite, Some(id));
        assert_eq!(with_invite.target, LoginTarget::Keys);
        for invalid in [
            "next=https://example.org",
            "next=/app/keys",
            "next=keys&next=keys",
            "purpose=review&next=keys",
        ] {
            assert_eq!(login_query(Some(invalid)), None);
        }
    }
}
