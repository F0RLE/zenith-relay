use super::{current_installation_query, installation_scalar};
use serde_json::Value;
use sqlx::PgPool;
use zenith_relay_core::merge_model_display_positions;

pub async fn owner_model_display_order<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    origin: &str,
    tag: &[u8],
    accounts: &Value,
) -> sqlx::Result<Option<Value>> {
    let view = installation_scalar(
        origin,
        current_installation_query!(closed "relay_hosted.owner_model_display_order($1,$4,$5)"),
    )
    .bind(tag)
    .bind(accounts)
    .fetch_one(pool)
    .await?;
    project(view)
}

pub async fn change_model_display_order(
    pool: &PgPool,
    origin: &str,
    tag: &[u8],
    expected: &str,
    desired: &[String],
    mut accounts: Value,
) -> sqlx::Result<Option<Value>> {
    // Only local moves need the projected order for no-op detection. The
    // locked write still checks the session, revision, membership and groups.
    if accounts.get("revision").is_some() && !desired.is_empty() {
        let Some(current) = owner_model_display_order(pool, origin, tag, &accounts).await? else {
            return Ok(None);
        };
        if current["revision"] == expected
            && current["items"]
                .as_array()
                .is_some_and(|items| items.iter().map(|item| &item["model"]).eq(desired))
        {
            accounts["unchanged_revision"] = Value::from(expected);
        }
    }
    let view = sqlx::query_scalar("SELECT relay_hosted.change_model_display_order($1,$2,$3,$4,$5)")
        .bind(origin)
        .bind(tag)
        .bind(expected)
        .bind(desired)
        .bind(accounts)
        .fetch_one(pool)
        .await?;
    project(view)
}

fn project(mut view: Option<Value>) -> sqlx::Result<Option<Value>> {
    if let Some(layout) = view.as_mut().filter(|v| v.get("local_revision").is_some()) {
        let items = layout["items"].as_array_mut().ok_or_else(invalid_layout)?;
        for block in items.chunk_by_mut(|a, b| a["publisher"] == b["publisher"]) {
            project_block(block)?;
        }
    }
    Ok(view)
}

fn invalid_layout() -> sqlx::Error {
    sqlx::Error::Protocol("invalid model display inventory".into())
}

fn project_block(block: &mut [Value]) -> sqlx::Result<()> {
    // Paid-only rows have no catalog position. Keep them as fixed anchors
    // before all local positions in the default order, never as insert targets.
    let mut catalog = Vec::with_capacity(block.len());
    let mut pending = false;
    let mut pinned = false;
    for (index, row) in block.iter_mut().enumerate() {
        let (position, new) = match row.get_mut("local") {
            None => (0, false),
            Some(local) => {
                let fields = local.as_object_mut().ok_or_else(invalid_layout)?;
                let new = fields
                    .remove("_pending")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(invalid_layout)?;
                let position = match fields.remove("_position") {
                    Some(Value::Null) if !new => 0,
                    Some(n) => n.as_u64().filter(|p| *p > 0).ok_or_else(invalid_layout)?,
                    None => return Err(invalid_layout()),
                };
                (position, new)
            }
        };
        pending |= new;
        pinned |= !new && position != 0;
        catalog.push((position, index, new));
    }
    if !pending || !pinned {
        return Ok(());
    }

    catalog.sort_unstable();
    let mut anchors = vec![None; block.len()];
    for (position, &(_, index, new)) in catalog.iter().enumerate() {
        if !new {
            anchors[index] = Some(position);
        }
    }
    let positions = merge_model_display_positions(block.len(), anchors.into_iter().flatten());
    let ordered: Vec<_> = positions
        .into_iter()
        .map(|p| block[catalog[p].1].take())
        .collect();
    for (row, item) in block.iter_mut().zip(ordered) {
        *row = item;
    }
    Ok(())
}
