use super::*;
use axum::extract::RawQuery;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Period {
    month: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expense {
    operation_id: Uuid,
    month: String,
    amount_micro_usd: String,
    account_id: Option<Uuid>,
}

#[derive(Serialize)]
pub(super) struct Account {
    pub id: Uuid,
    pub label: String,
    pub cost: Option<u64>,
}

fn local_accounts(admin: &Admin) -> http::ResponseResult<Vec<Account>> {
    if let Some(workspace) = &admin.local_accounts {
        return workspace.expense_accounts();
    }
    Ok(Vec::new())
}

fn merge_expense_accounts(
    data: &mut serde_json::Value,
    local: Vec<Account>,
) -> http::ResponseResult<()> {
    let partners = data["accounts"].as_array_mut().ok_or_else(unavailable)?;
    if local.is_empty() {
        return Ok(());
    }
    // Both lists use the existing opaque UUID field. A collision would make
    // the owner's selection ambiguous; never silently merge by ID or label.
    let local_ids: std::collections::HashSet<_> = local.iter().map(|a| a.id).collect();
    for partner in partners.iter() {
        let id = partner["id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(unavailable)?;
        if local_ids.contains(&id) {
            return Err(unavailable().into());
        }
    }
    partners.splice(
        0..0,
        local.into_iter().map(|account| serde_json::json!(account)),
    );
    Ok(())
}

fn month(value: &str) -> bool {
    let Some((year, number)) = value.split_once('-') else {
        return false;
    };
    value.len() == 7
        && year.len() == 4
        && number.len() == 2
        && [year, number]
            .into_iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
        && year >= "2000"
        && ("01"..="12").contains(&number)
}

pub(super) async fn read(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let input = http::parse_bounded_query::<Period>(raw.as_deref(), 32).map_err(|_| invalid())?;
    if !month(&input.month) {
        return Err(invalid().into());
    }
    let mut data = owner
        .fetch(
            db::current_installation_query!(closed
        "relay_hosted.owner_economics($1,$4,to_date($5,'YYYY-MM'))"),
            |q| q.bind(input.month),
        )
        .await?;
    merge_expense_accounts(&mut data, local_accounts(owner.admin)?)?;
    Ok(http::success(data))
}

pub(super) async fn impact(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(item): http::PathId,
) -> http::ResponseResult {
    let data = OwnerProjection::new(&s, &headers)?
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_tariff_impact($1,$4,$5)"),
            |q| q.bind(item),
        )
        .await?;
    if data.get("item").is_none() {
        return Err(http::not_found().await.into());
    }
    Ok(http::success(data))
}

pub(super) async fn record(State(s): State<App>, req: Request) -> http::ResponseResult {
    let (tag, (id, period, amount, account)) =
        confirmation::prepare_closed_change(&s, req, |req| async {
            let input: Expense = crate::setup::credential_bounded(req, 256)
                .await
                .ok_or_else(invalid)?;
            let amount = input
                .amount_micro_usd
                .parse::<i64>()
                .ok()
                .filter(|n| {
                    (1..=1_000_000_000_000).contains(n) && n.to_string() == input.amount_micro_usd
                })
                .ok_or_else(invalid)?;
            if input.operation_id.is_nil() || !month(&input.month) {
                return Err(invalid());
            }
            Ok((input.operation_id, input.month, amount, input.account_id))
        })
        .await?;
    let known = match account {
        None => false,
        // PostgreSQL checks partner eligibility at write time, not against
        // a possibly stale selection from the monthly report.
        Some(id) => local_accounts(s.auth.as_ref().ok_or_else(denied)?)?
            .iter()
            .any(|row| row.id == id),
    };
    let result: sqlx::Result<String> = sqlx::query_scalar(
        "SELECT relay_hosted.record_subscription_expense($1,$2,$3,to_date($4,'YYYY-MM'),$5,$6,$7)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(id)
    .bind(period)
    .bind(amount)
    .bind(account)
    .bind(known)
    .fetch_one(&s.pool)
    .await;
    Ok(match result.as_deref() {
        Ok("recorded") => StatusCode::NO_CONTENT.into_response(),
        Ok("invalid") => invalid(),
        Ok("denied") => denied(),
        Ok("conflict") => http::error(
            StatusCode::CONFLICT,
            "expense_conflict",
            "Operation already recorded.",
        ),
        _ => unavailable(),
    })
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_economics",
        "Invalid period or amount.",
    )
}

#[cfg(test)]
#[test]
fn expense_choices_keep_equal_labels_and_never_merge_unrelated_account_ids() {
    use serde_json::json;
    let source = Uuid::new_v4();
    let account = Uuid::new_v4();
    let local = |id| Account {
        id,
        label: "Fixture".into(),
        cost: Some(25),
    };
    let partner = json!({"id":source,"label":"Fixture","cost":null});
    let mut data = json!({"accounts":[partner],"subscriptions":"0"});
    merge_expense_accounts(&mut data, vec![]).unwrap();
    assert!(merge_expense_accounts(&mut data, vec![local(source)]).is_err());
    merge_expense_accounts(&mut data, vec![local(account)]).unwrap();
    assert_eq!(data["accounts"], json!([local(account), partner]));
    assert_eq!(data["subscriptions"], "0");
}
