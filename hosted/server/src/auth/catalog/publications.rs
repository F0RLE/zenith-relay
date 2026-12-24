use super::*;
use zenith_relay_core::is_hosted_model_id;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::auth) enum PriceTiming {
    Now { notify: bool },
    Scheduled { effective_at_s: i64, notify: bool },
}

impl PriceTiming {
    pub(in crate::auth) fn values(&self) -> (Option<i64>, bool) {
        match *self {
            Self::Now { notify } => (None, notify),
            Self::Scheduled {
                effective_at_s,
                notify,
            } => (Some(effective_at_s), notify),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Price {
        scope_id: Uuid,
        #[serde(deserialize_with = "revision::positive")]
        review_revision: i64,
        effective_at_s: i64,
        reason: String,
        rates: Prices,
    },
    Withdraw {
        scope_id: Uuid,
        effective_at_s: i64,
        reason: String,
    },
    Cancel {
        plan_id: Uuid,
    },
    Retime {
        plan_id: Uuid,
        timing: PriceTiming,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation_id: Uuid,
    model: String,
    #[serde(deserialize_with = "revision::positive")]
    expected_revision: i64,
    change: Action,
}

fn valid_announcement(scope: Uuid, time: i64, reason: &str) -> bool {
    !scope.is_nil()
        && (1..=253_402_300_799).contains(&time)
        && !reason.is_empty()
        && reason.trim() == reason
        && reason.chars().count() <= 160
        && !reason.chars().any(char::is_control)
}

impl Change {
    fn valid(&self) -> bool {
        !self.operation_id.is_nil()
            && is_hosted_model_id(&self.model)
            && match &self.change {
                Action::Price {
                    scope_id,
                    effective_at_s,
                    reason,
                    rates,
                    ..
                } => valid_announcement(*scope_id, *effective_at_s, reason) && rates.valid(),
                Action::Withdraw {
                    scope_id,
                    effective_at_s,
                    reason,
                } => valid_announcement(*scope_id, *effective_at_s, reason),
                Action::Cancel { plan_id } | Action::Retime { plan_id, .. } => {
                    !plan_id.is_nil() && *plan_id != self.operation_id
                }
            }
    }

    async fn apply(&self, s: &App, tag: &hmac::Tag, receipt_only: bool) -> Response {
        let (action, plan, time, rates, reason, scope, review) = match &self.change {
            Action::Retime { plan_id, timing } => {
                let (time, notify) = timing.values();
                let result = sqlx::query_scalar(
                    "SELECT relay_hosted.retime_model_price($1,$2,$3,$4,$5,$6,$7,$8,$9)",
                )
                .bind(&s.origin)
                .bind(tag.as_ref())
                .bind(self.operation_id)
                .bind(&self.model)
                .bind(self.expected_revision)
                .bind(plan_id)
                .bind(time)
                .bind(notify)
                .bind(receipt_only)
                .fetch_one(&s.pool)
                .await;
                return respond(result, self.operation_id);
            }
            Action::Price {
                scope_id,
                review_revision,
                effective_at_s,
                reason,
                rates,
            } => (
                "price",
                None,
                Some(*effective_at_s),
                Some(json!(rates)),
                Some(reason),
                Some(*scope_id),
                Some(*review_revision),
            ),
            Action::Withdraw {
                scope_id,
                effective_at_s,
                reason,
            } => (
                "withdraw",
                None,
                Some(*effective_at_s),
                None,
                Some(reason),
                Some(*scope_id),
                None,
            ),
            Action::Cancel { plan_id } => ("cancel", Some(*plan_id), None, None, None, None, None),
        };
        let result = sqlx::query_scalar(
            "SELECT relay_hosted.change_model_publication_plan($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(self.operation_id)
        .bind(&self.model)
        .bind(self.expected_revision)
        .bind(action)
        .bind(plan)
        .bind(time)
        .bind(rates)
        .bind(reason)
        .bind(scope)
        .bind(review)
        .bind(receipt_only)
        .fetch_one(&s.pool)
        .await;
        respond(result, self.operation_id)
    }
}

pub(in crate::auth) async fn read(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    owner_projection(
        &s,
        &headers,
        db::current_installation_query!(closed "relay_hosted.owner_model_publications($1,$4)"),
        query.is_some().then_some(invalid),
    )
    .await
}

pub(in crate::auth) async fn change(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    submit(&s, query, req, false).await
}

pub(in crate::auth) async fn receipt(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    req: Request,
) -> Response {
    submit(&s, query, req, true).await
}

async fn submit(s: &App, query: Option<String>, req: Request, receipt_only: bool) -> Response {
    match session_policy(s, query, req, invalid, |c: Change| c.valid().then_some(c)).await {
        Ok((tag, change)) => change.apply(s, &tag, receipt_only).await,
        Err(response) => response.into_response(),
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_model_publication",
        "Invalid model publication.",
    )
}

pub(super) const PENDING: MutationRejection = MutationRejection::conflict(
    "model_publication_pending",
    "Cancel the pending change first.",
);

fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    confirmation::mutation_response(result, operation_id, invalid, |code| {
        Some(match code {
            "plan_pending" => PENDING,
            "past" => PRICE_TIME_PAST,
            "not_applied" => MutationRejection::conflict(
                "model_publication_not_applied",
                "No result for that operation.",
            ),
            "due" => MutationRejection::conflict(
                "model_publication_due",
                "The effective time has passed.",
            ),
            "review_stale" => MutationRejection::conflict(
                "price_review_stale",
                "Review the current selling prices again.",
            ),
            "notice_period" => MutationRejection::conflict(
                "model_publication_notice_period",
                "Allow at least 24 hours' notice.",
            ),
            "conflict" | "inactive" => MutationRejection::conflict(
                "model_publication_changed",
                "Reload the current model publication.",
            ),
            "capacity" => MutationRejection::conflict(
                "model_publication_capacity",
                "Too many scheduled changes.",
            ),
            _ => return None,
        })
    })
}

pub(super) const PRICE_TIME_PAST: MutationRejection =
    MutationRejection::conflict("price_time_past", "Choose a future time.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_and_scheduled_are_distinct_explicit_commands() {
        let plan_id = Uuid::new_v4();
        let command = |timing| {
            serde_json::from_value::<Change>(json!({
                "operation_id": Uuid::new_v4(), "model": "fixture-model", "expected_revision": "1",
                "change": { "action": "retime", "plan_id": plan_id, "timing": timing }
            }))
        };
        assert!(
            command(json!({"mode":"now","notify":false}))
                .unwrap()
                .valid()
        );
        assert!(
            command(json!({"mode":"scheduled","effective_at_s":1900000000,"notify":true}))
                .unwrap()
                .valid()
        );
        assert!(command(json!({"mode":"now","effective_at_s":1900000000,"notify":true})).is_err());
        assert!(command(json!({"mode":"scheduled","notify":false})).is_err());
        assert!(command(json!({"mode":"now"})).is_err());
    }

    #[test]
    fn scheduled_price_validates_both_revisions_on_input() {
        let command = |expected, review| {
            serde_json::from_value::<Change>(json!({
                "operation_id": Uuid::new_v4(),
                "model": "fixture-model",
                "expected_revision": expected,
                "change": {
                    "action": "price",
                    "scope_id": Uuid::new_v4(),
                    "review_revision": review,
                    "effective_at_s": 1,
                    "reason": "Fixture notice",
                    "rates": {"input":"1","cached":"0","output":"1"},
                }
            }))
        };
        assert!(command("1", "9223372036854775806").unwrap().valid());
        for invalid in ["0", "01", "+1", "9223372036854775807"] {
            assert!(command(invalid, "1").is_err(), "{invalid}");
            assert!(command("1", invalid).is_err(), "{invalid}");
        }
    }
}
