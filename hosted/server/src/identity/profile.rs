use super::*;
use crate::config::{valid_method_code, valid_wallet_text};
use crate::db;
use axum::extract::Request;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) fn referral_rate() -> Result<i32, &'static str> {
    match std::env::var("ZENITH_RELAY_HOSTED_REFERRAL_BPS") {
        Err(std::env::VarError::NotPresent) => Ok(500),
        Ok(v) => v
            .parse()
            .ok()
            .filter(|n| matches!(n, 0 | 500))
            .ok_or("set ZENITH_RELAY_HOSTED_REFERRAL_BPS to 0 or 500"),
        Err(_) => Err("invalid referral configuration"),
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
    fee_micro_usd: Option<String>,
    due_at_s: i64,
    terms_revision: Option<String>,
    address: Option<String>,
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
    if body.operation_id.is_nil() {
        return invalid();
    }
    if body.method == "api" {
        if body.fee_micro_usd.as_deref() != Some("0")
            || body.due_at_s != 0
            || body.terms_revision.is_some()
            || body.address.is_some()
        {
            return invalid();
        }
        if db::closed_setup(&s.pool, &s.origin).await.is_err() {
            return unavailable();
        }
        return respond(
            auth.query_scalar(
                "SELECT relay_hosted.redeem_customer_referral($1,$2,$3,$4,$5,$6,'api',0,0)",
            )
            .bind(body.operation_id)
            .bind(amount)
            .fetch_one(&s.pool)
            .await,
        );
    }
    let (Some(revision), Some(address), Some(customer)) = (
        body.terms_revision.as_deref(),
        body.address.as_deref(),
        s.customer.as_ref(),
    ) else {
        return invalid();
    };
    if !valid_method_code(&body.method)
        || revision.len() != 64
        || !revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || body.fee_micro_usd.is_some()
        || body.due_at_s <= 0
        || amount < 50_000_000
        || amount % 10_000 != 0
    {
        return invalid();
    }
    let selected = customer.referral_payouts.get(&body.method, revision);
    if !valid_wallet_text(address) || selected.is_some_and(|method| !method.accepts(address)) {
        return http::error(
            StatusCode::BAD_REQUEST,
            "referral_address",
            "Invalid address for this network.",
        );
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    // A missing current quote cannot create a request, but can acknowledge an exact committed retry.
    let terms = selected.map(|method| sqlx::types::Json(&method.terms));
    respond(
        auth.query_scalar(
            "SELECT relay_hosted.request_referral_payout($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(body.operation_id)
        .bind(amount)
        .bind(body.method.as_str())
        .bind(revision)
        .bind(body.due_at_s)
        .bind(address)
        .bind(terms)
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

async fn read(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let auth = credential(&s, &headers, false)?;
    let customer = s.customer.as_ref().ok_or_else(denied)?;
    let mut value: Value = auth.closed_read(
        &s.pool,
        db::current_installation_query!(closed "relay_hosted.read_customer_referrals($1,$4,$5,$6,$7)"),
        |q| q.bind(customer.referral_bps),
    ).await?;
    value["payout_methods"] = json!(customer.referral_payouts.terms().collect::<Vec<_>>());
    Ok(http::success(value))
}
