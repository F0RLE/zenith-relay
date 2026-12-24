//! Per-result tariffs authorize a model in the native Images lane, not a
//! text source. The in-process scheduler owns account selection and leases.
use super::*;
use crate::{inference::images::account, vault::ImportRoute};

fn source(bridge: &Bridge, key: &hmac::Key, model: &str, price: u64) -> Uuid {
    opaque_id(
        key,
        "image-pool",
        &format!("{}\0{model}\0{price}", bridge.endpoint),
    )
}

pub(in crate::auth::local_accounts::pool) fn validate(
    store: &Store,
    model: &str,
    requested_price: Option<u64>,
) -> http::ResponseResult<()> {
    if !account::image_id(model) {
        return Err(invalid().into());
    }
    let order = &store.model_order;
    let saved = order.image_prices.get(model).copied();
    let Some(price) = requested_price.or(saved) else {
        return Err(http::error(
            StatusCode::CONFLICT,
            "account_price_invalid",
            "Set an image price.",
        )
        .into());
    };
    if !(1..=1_000_000_000).contains(&price) {
        return Err(invalid().into());
    }
    if !store.accounts.iter().any(|row| {
        store.auth.account(row.method)
            && row.trash.is_none()
            && row.operating.in_pool
            && store.is_selected(row.id)
            && member_rules::models(row).any(|id| id == model)
    }) {
        return Err(changed().into());
    }
    // A live price cannot be changed underneath a customer's hold.
    if order
        .enabled_models
        .as_ref()
        .is_some_and(|ids| ids.contains(&model_id_key(model)))
        && saved.is_some_and(|saved| saved != price)
    {
        return Err(changed().into());
    }
    Ok(())
}

pub(super) async fn stage<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace: &Workspace,
    tag: &hmac::Tag,
    model: &str,
    price: u64,
) -> http::ResponseResult<()> {
    let bridge = workspace.pool.supply.as_ref().ok_or_else(not_found)?;
    let key = workspace
        .store
        .lock()
        .map_err(|_| storage_error())?
        .supply_key();
    let supplier = source(bridge, &key, model, price);
    let staged: bool =
        sqlx::query_scalar("SELECT relay_hosted.stage_account_images($1,$2,$3,$4,$5,$6)")
            .bind(&bridge.origin)
            .bind(tag.as_ref())
            .bind(supplier)
            .bind(model)
            .bind(&bridge.endpoint)
            .bind(price as i64)
            .fetch_one(db)
            .await
            .map_err(|_| storage_error())?;
    if !staged {
        return Err(changed().into());
    }
    if !bridge.is_server() {
        let vault = workspace.proxy_vault.as_ref().ok_or_else(not_found)?;
        let operation = opaque_id(&key, "provision", &supplier.to_string());
        let token = account_dispatch::credential(&key, supplier);
        vault
            .provision_api(operation, supplier, token.as_bytes(), ImportRoute::Direct)
            .await
            .map_err(|_| storage_error())?;
    }
    Ok(())
}

pub(super) async fn renew(bridge: &Bridge, workspace: &Workspace) -> http::ResponseResult<()> {
    if workspace
        .store
        .lock()
        .map_err(|_| storage_error())?
        .model_order
        .image_prices
        .is_empty()
    {
        return Ok(());
    }
    let members = workspace.with_member_view(
        zenith_relay_core::GatewayRuntime::candidate_runtime_statuses,
        |store, runtime| Ok(snapshot(bridge, store, runtime)),
    )?;
    write(bridge, members, &bridge.runtime).await
}

pub(super) fn snapshot(
    bridge: &Bridge,
    store: &Store,
    runtime: &super::super::MemberStatuses,
) -> Option<(Vec<Uuid>, Vec<Uuid>)> {
    if store.model_order.image_prices.is_empty() {
        return None;
    }
    let mut configured = BTreeSet::new();
    let mut ready = BTreeSet::new();
    let key = store.supply_key();
    let now = now_ms();
    for row in &store.accounts {
        if !row.operating.in_pool || row.trash.is_some() {
            continue;
        }
        let membership = sale_pricing::membership(store, row, runtime, now);
        for model in member_rules::models(row).filter(|id| account::image_id(id)) {
            let Some(&price) = store.model_order.image_prices.get(model) else {
                continue;
            };
            let state = membership(&model_id_key(model));
            if matches!(state, sale_pricing::Membership::Absent) {
                continue;
            }
            let supplier = source(bridge, &key, model, price);
            configured.insert(supplier);
            if matches!(state, sale_pricing::Membership::Ready) {
                ready.insert(supplier);
            }
        }
    }
    Some((
        configured.into_iter().collect(),
        ready.into_iter().collect(),
    ))
}

pub(super) async fn write<'e>(
    bridge: &Bridge,
    members: Option<(Vec<Uuid>, Vec<Uuid>)>,
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> http::ResponseResult<()> {
    let Some((configured, ready)) = members else {
        return Ok(());
    };
    sqlx::query("SELECT relay_hosted.refresh_account_images($1,$2,$3)")
        .bind(&bridge.origin)
        .bind(configured)
        .bind(ready)
        .execute(db)
        .await
        .map_err(|_| storage_error())?;
    Ok(())
}

pub(super) fn resolve(workspace: &Workspace, supplier: Uuid, model: &str) -> Option<Dispatch> {
    let bridge = workspace.pool.supply.as_ref()?;
    let store = workspace.store.lock().ok()?;
    let price = *store.model_order.image_prices.get(model)?;
    let id = model_id_key(model);
    let now = now_ms();
    if source(bridge, &store.supply_key(), model, price) != supplier
        || !store.accounts.iter().any(|row| {
            store
                .pending
                .as_ref()
                .is_none_or(|edit| !edit.blocks(row.id))
                && super::super::can_dispatch(row, now)
                && sale_pricing::configured(&store, row, &id)
                && member_rules::models(row).any(|name| name == model)
        })
    {
        return None;
    }
    let live = workspace.pool.live.lock().ok()?;
    Some(Dispatch {
        router: live.router.clone(),
        key: live.image_key.clone()?,
    })
}

pub(super) async fn send(State(workspace): State<Arc<Workspace>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let raw =
        match tokio::time::timeout(Duration::from_secs(10), to_bytes(body, account::MAX_BYTES))
            .await
        {
            Ok(Ok(body)) => body,
            Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
        };
    let Some((supplier, rid)) = verify_request(
        &workspace,
        &parts.headers,
        &raw,
        account_dispatch::verify_image,
    ) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(input) = account::parse(&raw) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    drop(raw);
    let Some(bridge) = &workspace.pool.supply else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !matches!(
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.consume_account_image($1,$2,$3,$4,$5,$6)"
        )
        .bind(&bridge.origin)
        .bind(supplier)
        .bind(rid)
        .bind(&input.model)
        .bind(input.action.name())
        .bind(input.preset.name())
        .fetch_one(&bridge.runtime)
        .await,
        Ok(true)
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(route) = resolve(&workspace, supplier, &input.model) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let path = if input.action.is_generation() {
        "/v1/images/generations"
    } else {
        "/v1/images/edits"
    };
    route.post(path, input.body).await
}
