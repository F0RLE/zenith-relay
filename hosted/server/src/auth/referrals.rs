use super::*;
use confirmation::{Execution, Submission};
use serde::Deserialize;
use uuid::Uuid;

pub(super) async fn read(State(s): State<App>, headers: HeaderMap) -> Response {
    owner_projection(
        &s,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_referrals($1,$4)"),
        None,
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    operation_id: Uuid,
    action: String,
    target: Option<Uuid>,
    method: Option<String>,
    value: Option<i64>,
    reference: Option<Uuid>,
}

impl confirmation::OwnerAction for Change {
    fn audit(&self) -> (&'static str, Option<Uuid>) {
        ("referral_payment", Some(self.operation_id))
    }
}

impl Change {
    pub(super) async fn execute(&self, s: &App, proof: Execution<'_>) -> sqlx::Result<String> {
        proof.query(
            &s.origin,
            "SELECT relay_hosted.change_owner_referrals($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            |query| {
                query
                    .bind(self.operation_id)
                    .bind(&self.action)
                    .bind(self.target)
                    .bind(&self.method)
                    .bind(self.value)
                    .bind(self.reference)
            },
        )
        .fetch_one(&s.pool)
        .await
    }

    pub(super) fn respond(&self, result: sqlx::Result<String>) -> Response {
        response(result, self.operation_id)
    }
}

pub(super) async fn options(State(s): State<App>, req: Request) -> Response {
    let tag = match owner_mutation(&s, req.headers()) {
        Ok(tag) => tag,
        Err(e) => return e.response(),
    };
    let Some(change) = crate::setup::credential::<Change>(req).await else {
        return invalid();
    };
    payment_confirmation::Command::Referral(change)
        .submit(&s, tag, Submission::Options)
        .await
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "referral_invalid",
        "Invalid referral action.",
    )
}

fn response(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    match result.as_deref() {
        Ok("applied") => confirmation::receipt(operation_id),
        Ok("denied") => denied(),
        Ok("invalid") => invalid(),
        Ok("missing") => http::error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Referral item not found.",
        ),
        Ok("not_due") => http::error(
            StatusCode::CONFLICT,
            "referral_not_due",
            "Payout is not due yet.",
        ),
        Ok("balance") => http::error(
            StatusCode::CONFLICT,
            "referral_balance",
            "The reserved reward no longer covers this payout.",
        ),
        Ok("conflict" | "passkey_changed" | "expired") => http::error(
            StatusCode::CONFLICT,
            "referral_changed",
            "Referral state or confirmation changed.",
        ),
        _ => unavailable(),
    }
}
