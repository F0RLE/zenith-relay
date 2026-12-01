use super::*;
use crate::accounting::Rate;
use axum::extract::{Path, RawQuery};
use confirmation::{ChangeQuery, MutationRejection};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub(super) mod display_order;
pub(super) mod member_models;
pub(super) mod price_drafts;
pub(super) mod publications;
mod review;
mod revision;
pub(super) mod rotation;
pub(super) mod supply;
pub(super) mod templates;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    bound(serialize = "T: Copy + Into<Option<Rate>> + Serialize")
)]
struct Prices<T = Rate> {
    #[serde(skip_serializing_if = "rate_is_absent")]
    input: T,
    #[serde(skip_serializing_if = "rate_is_absent")]
    cached: T,
    #[serde(skip_serializing_if = "rate_is_absent")]
    output: T,
}

fn rate_is_absent<T: Copy + Into<Option<Rate>>>(rate: &T) -> bool {
    (*rate).into().is_none()
}

impl<T: Copy> Prices<T> {
    fn rates(&self) -> [T; 3] {
        [self.input, self.cached, self.output]
    }
}

impl<T: Copy + Into<Option<Rate>>> Prices<T> {
    fn valid(&self) -> bool {
        self.rates()
            .into_iter()
            .filter_map(Into::into)
            .all(Rate::fits_text_catalog)
    }
}

impl Prices {
    fn any_rate_above(&self, baseline: Self) -> bool {
        self.rates()
            .into_iter()
            .zip(baseline.rates())
            .any(|(rate, previous)| rate > previous)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum OptionalMarkup {
    Percent(Rate),
    Unset(()),
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceMarkup {
    expected_revision: String,
    percent: OptionalMarkup,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Admit,
    Save,
    Review,
    Publish,
    Suspend,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum SuspensionReason {
    Security,
    Capacity,
    Authorization,
}

impl Action {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Admit => "admit",
            Self::Save => "save",
            Self::Review => "review",
            Self::Publish => "publish",
            Self::Suspend => "suspend",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestChange {
    operation_id: Uuid,
    expected_revision: String,
    action: Action,
    rates: Option<Prices>,
    purchase_rates: Option<Prices>,
    source_markup: Option<SourceMarkup>,
    sale_rule: Option<review::Rule>,
    suspension_reason: Option<SuspensionReason>,
}

impl RequestChange {
    fn validate(&self) -> Option<i64> {
        let revision = parse_revision(&self.expected_revision)?;
        if self.operation_id.is_nil()
            || matches!(self.action, Action::Save)
                != (self.rates.is_some()
                    || self.purchase_rates.is_some()
                    || self.source_markup.is_some())
            || matches!(self.action, Action::Review) != self.sale_rule.is_some()
            || (!matches!(self.action, Action::Suspend) && self.suspension_reason.is_some())
            || [&self.rates, &self.purchase_rates]
                .into_iter()
                .flatten()
                .any(|p| !p.valid())
            || self.source_markup.as_ref().is_some_and(|source| {
                parse_revision(&source.expected_revision).is_none()
                    || matches!(source.percent, OptionalMarkup::Percent(p) if !p.fits_text_catalog())
            })
            || self.sale_rule.as_ref().is_some_and(|r| !r.valid())
        {
            return None;
        }
        Some(revision)
    }
}

fn valid_member_order(ids: &[Uuid]) -> bool {
    let mut seen = BTreeSet::new();
    ids.len() <= 128 && ids.iter().all(|id| !id.is_nil() && seen.insert(id))
}

async fn read_rule_settings(
    s: &App,
    id: Uuid,
    headers: &HeaderMap,
    sql: &'static str,
) -> http::ResponseResult {
    let view = OwnerProjection::new(s, headers)?
        .fetch(sql, |query| query.bind(id))
        .await?;
    if view["result"] != "ok" {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(view))
}

async fn session_policy<C: DeserializeOwned, T>(
    s: &App,
    query: Option<String>,
    req: Request,
    invalid: fn() -> Response,
    parse: impl FnOnce(C) -> Option<T>,
) -> http::ResponseResult<(hmac::Tag, T)> {
    confirmation::prepare_closed_change(s, req, |req| async move {
        if query.is_some() {
            return Err(invalid());
        }
        crate::setup::credential(req)
            .await
            .and_then(parse)
            .ok_or_else(invalid)
    })
    .await
}

pub(super) async fn read(State(s): State<App>, h: HeaderMap) -> Response {
    owner_projection_value(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.owner_text_rules($1,$4)"),
        None,
    )
    .await
    .map_or_else(http::Rejection::into_response, |items| {
        http::success(json!({"items":items}))
    })
}

pub(super) async fn activity(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    owner_projection(
        &s,
        &h,
        db::current_installation_query!(closed "relay_hosted.owner_pool_activity($1,$4)"),
        query.is_some().then_some(|| {
            http::error(
                StatusCode::BAD_REQUEST,
                "invalid_filter",
                "Pool activity does not accept filters.",
            )
        }),
    )
    .await
}

pub(super) async fn change(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> http::ResponseResult {
    let (tag, (item, revision, command)) =
        confirmation::prepare_closed_change(&s, req, |req| async move {
            let item = id.parse::<Uuid>().map_err(|_| invalid())?;
            let command = crate::setup::credential::<RequestChange>(req)
                .await
                .ok_or_else(invalid)?;
            let revision = command.validate().ok_or_else(invalid)?;
            Ok((item, revision, command))
        })
        .await?;
    Ok(apply_rule_change(&s, &tag, item, revision, command).await)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_model_rule",
        "Invalid model rule.",
    )
}

async fn apply_rule_change(
    s: &App,
    tag: &hmac::Tag,
    item: Uuid,
    revision: i64,
    cmd: RequestChange,
) -> Response {
    let payload = if let Some(rule) = cmd.sale_rule {
        let result = sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_text_price_inputs($1,$2,$3,$4)",
        )
        .bind(&s.origin)
        .bind(tag.as_ref())
        .bind(item)
        .bind(rule.inherits())
        .fetch_one(&s.pool)
        .await;
        let inputs = match result {
            Ok(Some(inputs)) => inputs,
            Ok(None) => return denied(),
            Err(_) => return unavailable(),
        };
        let Some(prepared) = review::prepare(item, rule, inputs) else {
            return unavailable();
        };
        prepared
    } else if let Some(reason) = cmd.suspension_reason {
        json!({ "suspension_reason": reason })
    } else if cmd.purchase_rates.is_none() && cmd.source_markup.is_none() {
        cmd.rates.map_or_else(|| json!({}), |sale| json!(sale))
    } else {
        let mut payload = serde_json::Map::new();
        if let Some(sale) = cmd.rates {
            payload.insert("sale".into(), json!(sale));
        }
        if let Some(cost) = cmd.purchase_rates {
            payload.insert("purchase".into(), json!(cost));
        }
        if let Some(markup) = cmd.source_markup {
            payload.insert("source_markup".into(), json!(markup));
        }
        Value::Object(payload)
    };
    let result = sqlx::query_scalar(
        "SELECT relay_hosted.change_text_rule($1,$2,$3,$4,$5,$6,$7,NULL,NULL,NULL,NULL,NULL,NULL)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(item)
    .bind(cmd.operation_id)
    .bind(revision)
    .bind(cmd.action.as_str())
    .bind(payload)
    .fetch_one(&s.pool)
    .await;
    respond(result, cmd.operation_id)
}

fn respond(result: sqlx::Result<String>, operation_id: Uuid) -> Response {
    if result
        .as_ref()
        .is_err_and(|e| e.as_database_error().and_then(|e| e.code()).as_deref() == Some("RH005"))
    {
        return publications::PENDING.response();
    }
    confirmation::mutation_response(result, operation_id, invalid, |code| {
        Some(match code {
            "missing" => MutationRejection::Missing,
            "notice_required" => MutationRejection::conflict(
                "price_notice_required",
                "A price increase needs advance notice.",
            ),
            "purchase_required" => MutationRejection::conflict(
                "purchase_prices_required",
                "Set purchase prices before publishing.",
            ),
            "review_stale" => MutationRejection::conflict(
                "price_review_stale",
                "Review prices again after the purchase inputs changed.",
            ),
            "no_proposal" => MutationRejection::conflict(
                "no_price_proposal",
                "No admitted source can propose a selling price under that rule.",
            ),
            "unrepresentable" => MutationRejection::conflict(
                "unrepresentable_markup",
                "The calculated price exceeds the supported range or precision.",
            ),
            "conflict" | "inactive" => {
                MutationRejection::conflict("rule_changed", "Review the current model rule.")
            }
            _ => return None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_prices_require_all_fields_while_templates_keep_zero_and_omission_distinct() {
        let free = json!({"cached": "0.000000000000"});
        assert!(serde_json::from_value::<Prices>(free.clone()).is_err());
        let template: Prices<Option<Rate>> = serde_json::from_value(free.clone()).unwrap();
        assert!(template.valid());
        assert_eq!(json!(template), free);

        let inherit =
            serde_json::from_value::<Prices<Option<Rate>>>(json!({"cached": null})).unwrap();
        assert!(inherit.valid());
        assert_eq!(json!(inherit), json!({}));
        assert!(
            serde_json::from_value::<Prices<Option<Rate>>>(json!({"cache_write": "0"})).is_err()
        );
    }

    #[test]
    fn complete_and_partial_prices_share_the_same_component_limits() {
        for (rate, valid) in [
            ("999999999999.999999999999", true),
            ("1000000000000", false),
        ] {
            let rates = json!({"input": "0", "cached": rate, "output": "1"});
            assert_eq!(
                serde_json::from_value::<Prices>(rates.clone())
                    .unwrap()
                    .valid(),
                valid
            );
            assert_eq!(
                serde_json::from_value::<Prices<Option<Rate>>>(rates)
                    .unwrap()
                    .valid(),
                valid
            );
        }
    }

    #[test]
    fn a_price_increase_checks_each_component_independently() {
        let original: Prices =
            serde_json::from_value(json!({"input": "2", "cached": "0", "output": "4"})).unwrap();
        let new: Prices = serde_json::from_value(
            json!({"input": "1", "cached": "0.000000000001", "output": "4"}),
        )
        .unwrap();
        assert!(new.any_rate_above(original));
        assert!(original.any_rate_above(new));
        assert!(!original.any_rate_above(original));
    }

    #[test]
    fn member_order_is_bounded_unique_and_non_nil() {
        let mut ids: Vec<_> = (1..=128).rev().map(Uuid::from_u128).collect();
        assert!(valid_member_order(&[]));
        assert!(valid_member_order(&ids));
        ids.push(Uuid::from_u128(129));
        assert!(!valid_member_order(&ids));
        ids.pop();
        ids[127] = ids[0];
        assert!(!valid_member_order(&ids));
        ids[127] = Uuid::nil();
        assert!(!valid_member_order(&ids));
    }
}
