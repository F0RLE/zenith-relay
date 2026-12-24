use super::{
    App, Workspace, http, pool, storage_error,
    store::{self, Account, Store},
};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};
use uuid::Uuid;
use zenith_relay_core::{
    PoolRoutingPolicy,
    accounts::{
        AccountRouteGroup,
        handoff::{self, Action, Batch, Direction, ProtectedText, Reply, Selection},
    },
};

const MAX_RECEIPTS: usize = 8_192;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Journal {
    parked: Option<Parked>,
    receipts: BTreeMap<Uuid, Receipt>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Parked {
    operation: Uuid,
    // Receipts bind the selection; a retry must also return the original bundle.
    fingerprint: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_fingerprint: Option<[u8; 32]>,
    selection: Vec<Selection>,
    rows: Vec<Account>,
    routes: Vec<AccountRouteGroup>,
    original_rotation: PoolRoutingPolicy,
}

#[derive(Clone, Deserialize, Serialize)]
struct Receipt {
    direction: Direction,
    fingerprint: [u8; 32],
    rejected: Option<String>,
}

impl Journal {
    pub(super) fn is_empty(&self) -> bool {
        self.parked.is_none() && self.receipts.is_empty()
    }

    pub(super) fn validate_inventory(&self, accounts: &[Account]) -> Result<(), &'static str> {
        if let Some(parked) = &self.parked {
            check_reservations(accounts, &parked.rows)?;
        }
        Ok(())
    }

    fn receipt(
        &self,
        id: Uuid,
        direction: Direction,
        fingerprint: Option<[u8; 32]>,
    ) -> http::ResponseResult<Option<Reply>> {
        self.receipts
            .get(&id)
            .map(|saved| {
                if saved.direction != direction
                    || fingerprint.is_some_and(|input| input != saved.fingerprint)
                {
                    return Err(error(handoff::CONFLICT));
                }
                Ok(match &saved.rejected {
                    Some(code) => Reply::Rejected { code: code.clone() },
                    None => Reply::Committed,
                })
            })
            .transpose()
    }

    fn record(
        &mut self,
        id: Uuid,
        direction: Direction,
        fingerprint: [u8; 32],
        rejected: Option<&str>,
    ) {
        self.receipts.insert(
            id,
            Receipt {
                direction,
                fingerprint,
                rejected: rejected.map(str::to_owned),
            },
        );
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new().route(handoff::PATH, get(status).post(dispatch))
}

fn native_request(headers: &HeaderMap) -> bool {
    crate::auth::browser::one(headers, handoff::NATIVE_HEADER) == Some("1")
        && !headers.keys().any(|name| {
            name == header::ORIGIN
                || name == header::REFERER
                || name.as_str().starts_with("sec-fetch-")
        })
}

async fn authorize(
    s: &App,
    headers: &HeaderMap,
) -> http::ResponseResult<(Arc<Workspace>, sqlx::Transaction<'static, sqlx::Postgres>)> {
    if !native_request(headers) || !super::local_origin(&s.origin) {
        return Err(super::not_found().into());
    }
    let (workspace, tag) = super::authorize(s, headers, false).await?;
    // A native header isn't an installation proof. Check before Desktop
    // parks local accounts, and again while committing any operation.
    let lease = super::super::desktop_auth::Binding(None)
        .lock(s, &tag)
        .await?;
    Ok((workspace, lease))
}

fn workspace_id(store: &Store) -> http::ResponseResult<Uuid> {
    Uuid::parse_str(store.host_id.strip_prefix("urn:uuid:").unwrap_or(""))
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or_else(|| storage_error().into())
}

fn success<T: Serialize>(data: T) -> Response {
    let mut reply = http::success(data);
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    reply
}

async fn status(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let (workspace, _lease) = authorize(&s, &headers).await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    Ok(success(workspace_id(&store)?))
}

async fn dispatch(State(s): State<App>, request: Request) -> http::ResponseResult {
    let (parts, body) = request.into_parts();
    if !native_request(&parts.headers)
        || !super::local_origin(&s.origin)
        || crate::auth::browser::one(&parts.headers, "content-type") != Some("application/json")
    {
        return Err(error(handoff::INVALID));
    }
    let body = to_bytes(body, handoff::MAX_BYTES)
        .await
        .map_err(|_| error(handoff::INVALID))?;
    let input: handoff::Request =
        serde_json::from_slice(&body).map_err(|_| error(handoff::INVALID))?;
    drop(body);
    let (workspace, _lease) = authorize(&s, &parts.headers).await?;
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    if input.operation.is_nil() || input.workspace != workspace_id(&store)? {
        return Err(error(handoff::UNAVAILABLE));
    }
    let reply = apply(&workspace, &mut store, input.operation, input.action)?;
    Ok(success(reply))
}

fn apply(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    id: Uuid,
    action: Action,
) -> http::ResponseResult<Reply> {
    let (direction, fingerprint) = match &action {
        Action::Receive { batch } => (
            Direction::ToServer,
            Some(handoff::fingerprint(batch).map_err(error)?),
        ),
        Action::Prepare { selection } => (
            Direction::ToDesktop,
            Some(handoff::fingerprint(selection).map_err(error)?),
        ),
        Action::Finish | Action::Cancel => (Direction::ToDesktop, None),
    };
    if let Some(reply) = store.moves.receipt(id, direction, fingerprint)? {
        return Ok(reply);
    }
    if store.moves.receipts.len() >= MAX_RECEIPTS
        && !store
            .moves
            .parked
            .as_ref()
            .is_some_and(|p| p.operation == id)
    {
        return Err(storage_error().into());
    }
    match (action, fingerprint) {
        (Action::Receive { batch }, Some(fingerprint)) => {
            receive(workspace, store, id, fingerprint, batch)
        }
        (Action::Prepare { selection }, Some(fingerprint)) => {
            prepare(workspace, store, id, fingerprint, selection)
        }
        (Action::Finish, None) => settle(workspace, store, id, true),
        (Action::Cancel, None) => settle(workspace, store, id, false),
        _ => Err(error(handoff::INVALID)),
    }
}

fn receive(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    id: Uuid,
    fingerprint: [u8; 32],
    batch: Batch,
) -> http::ResponseResult<Reply> {
    if store.moves.parked.is_some() {
        return Err(error(handoff::BUSY));
    }
    let rows = match prepare_receive(store, &batch) {
        Ok(rows) => rows,
        Err(code) => return reject(store, id, Direction::ToServer, fingerprint, code),
    };
    let mut journal = store.moves.clone();
    journal.record(id, Direction::ToServer, fingerprint, None);
    let mut next = store.accounts.clone();
    let changed = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    next.extend(rows);
    let mut routes = store.routes.clone();
    routes.extend(batch.routes);
    commit(workspace, store, next, routes, &changed, journal, None)?;
    Ok(Reply::Committed)
}

fn prepare_receive(store: &Store, batch: &Batch) -> Result<Vec<Account>, &'static str> {
    batch.validate()?;
    let rows = batch
        .accounts
        .iter()
        .map(from_wire)
        .collect::<Result<Vec<_>, _>>()?;
    check_reservations(&store.accounts, &rows)?;
    Ok(rows)
}

fn check_reservations(existing: &[Account], incoming: &[Account]) -> Result<(), &'static str> {
    handoff::check_reservations(
        existing.len(),
        store::MAX_ACCOUNTS,
        incoming,
        existing,
        |new, old| old.id == new.id || old.method == new.method && old.identity == new.identity,
    )
}

fn prepare(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    id: Uuid,
    fingerprint: [u8; 32],
    selection: Vec<Selection>,
) -> http::ResponseResult<Reply> {
    if let Some(parked) = &store.moves.parked {
        if parked.operation == id
            && parked.selection == selection
            && parked.fingerprint == fingerprint
        {
            // An older journal already holds the exact rows and links but only
            // pinned the selection. Never rebuild a retry from live accounts.
            let batch = parked.wire_batch().map_err(error)?;
            if let Some(saved) = &parked.batch_fingerprint {
                batch.validate_reserved(saved).map_err(error)?;
            }
            return Ok(Reply::Parked { batch });
        }
        return Err(error(handoff::BUSY));
    }
    let ids = match selected_ids(store, &selection) {
        Ok(ids) => ids,
        Err(code) => return reject(store, id, Direction::ToDesktop, fingerprint, code),
    };
    let _locks = ids
        .iter()
        .map(|id| {
            workspace
                .pool
                .auth
                .host
                .try_lock_account(*id)
                .ok_or_else(|| error(handoff::BUSY))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let names = ids.iter().map(Uuid::to_string).collect::<HashSet<_>>();
    let (rows, keep): (Vec<_>, Vec<_>) = store
        .accounts
        .iter()
        .cloned()
        .partition(|row| ids.contains(&row.id));
    if rows.iter().any(|row| row.operating.rotation.is_some()) {
        return Err(error(handoff::BUSY));
    }
    if let Err(code) = check_reservations(&keep, &rows) {
        return reject(store, id, Direction::ToDesktop, fingerprint, code);
    }
    let (routes, keep_routes): (Vec<_>, Vec<_>) = store
        .routes
        .iter()
        .cloned()
        .partition(|group| names.contains(&group.selected_account_id));
    let mut parked = Parked {
        operation: id,
        fingerprint,
        batch_fingerprint: None,
        selection,
        rows,
        routes,
        original_rotation: current_rotation(store),
    };
    let batch = match parked.wire_batch().and_then(|batch| {
        batch.validate()?;
        parked.batch_fingerprint = Some(handoff::fingerprint(&batch)?);
        Ok(batch)
    }) {
        Ok(batch) => batch,
        Err(code) => return reject(store, id, Direction::ToDesktop, fingerprint, code),
    };
    let mut journal = store.moves.clone();
    journal.parked = Some(parked);
    commit(workspace, store, keep, keep_routes, &ids, journal, None)?;
    store.removal_epoch = store.removal_epoch.wrapping_add(1);
    if let Some(parked) = &store.moves.parked {
        for row in &parked.rows {
            workspace
                .pool
                .auth
                .authority
                .remove(&row.operating.binding.to_string());
        }
    }
    Ok(Reply::Parked { batch })
}

fn selected_ids(store: &Store, selection: &[Selection]) -> Result<Vec<Uuid>, &'static str> {
    handoff::expand_selection(
        selection,
        |selected| {
            (store.is_selected(selected.id)
                && store.trash_revision(selected.id) == Some(selected.revision))
            .then(|| store.route_ids(selected.id))
        },
        |&id| store.active_account(id).is_some(),
    )
}

fn settle(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    id: Uuid,
    finish: bool,
) -> http::ResponseResult<Reply> {
    let Some(parked) = store
        .moves
        .parked
        .as_ref()
        .filter(|job| job.operation == id)
    else {
        return Err(error(handoff::CONFLICT));
    };
    let mut journal = store.moves.clone();
    journal.parked = None;
    if finish {
        journal.record(id, Direction::ToDesktop, parked.fingerprint, None);
        save_journal(store, journal)?;
        return Ok(Reply::Committed);
    }
    let mut rows = parked.rows.clone();
    let mut next = store.accounts.clone();
    let mut routes = store.routes.clone();
    routes.extend_from_slice(&parked.routes);
    let ids: BTreeSet<_> = rows.iter().map(|row| row.id.to_string()).collect();
    let mut policy = current_rotation(store);
    handoff::restore_rotation(
        &mut policy,
        &parked.original_rotation,
        &ids.iter().map(String::as_str).collect(),
    );
    let mut changed = Vec::with_capacity(rows.len());
    for row in &mut rows {
        // The old runtime's credential incarnation was retired when parked.
        let grant = row.stored_credential().ok_or_else(storage_error)?;
        let binding = Uuid::new_v4();
        let credential = grant
            .for_handoff(&binding.to_string())
            .map_err(|_| storage_error())?;
        row.operating.binding = binding;
        row.operating.revision = Uuid::new_v4();
        row.operating.secret = Some(store::Secret(
            credential.to_secret_json().map_err(|_| storage_error())?,
        ));
        row.credential = None;
        changed.push(row.id);
    }
    next.extend(rows);
    journal.record(
        id,
        Direction::ToDesktop,
        parked.fingerprint,
        Some(handoff::CONFLICT),
    );
    commit(
        workspace,
        store,
        next,
        routes,
        &changed,
        journal,
        Some(policy),
    )?;
    Ok(Reply::Rejected {
        code: handoff::CONFLICT.into(),
    })
}

fn commit(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    accounts: Vec<Account>,
    routes: Vec<AccountRouteGroup>,
    changed: &[Uuid],
    journal: Journal,
    policy: Option<PoolRoutingPolicy>,
) -> http::ResponseResult<()> {
    let previous = std::mem::replace(&mut store.moves, journal);
    let previous_routing = store.pool_routing.clone();
    if let Some(policy) = policy {
        store.pool_routing = Some(policy);
    }
    if let Err(error) = workspace
        .pool
        .commit_routes(store, accounts, changed, routes)
    {
        store.moves = previous;
        store.pool_routing = previous_routing;
        return Err(error);
    }
    pool::reconcile_refresh(workspace, store);
    pool::automation_changed(workspace, store);
    Ok(())
}

fn current_rotation(store: &Store) -> PoolRoutingPolicy {
    pool::rotation::inventory(&store.accounts, &store.routes).reconcile(store.pool_routing.as_ref())
}

fn reject(
    store: &mut Store,
    id: Uuid,
    direction: Direction,
    fingerprint: [u8; 32],
    code: &'static str,
) -> http::ResponseResult<Reply> {
    let mut journal = store.moves.clone();
    journal.record(id, direction, fingerprint, Some(code));
    save_journal(store, journal)?;
    Ok(Reply::Rejected { code: code.into() })
}

fn save_journal(store: &mut Store, journal: Journal) -> http::ResponseResult<()> {
    let previous = std::mem::replace(&mut store.moves, journal);
    if store.save(&store.accounts).is_err() {
        store.moves = previous;
        return Err(storage_error().into());
    }
    Ok(())
}

impl Parked {
    fn wire_batch(&self) -> Result<Batch, &'static str> {
        let ids: HashSet<_> = self.rows.iter().map(|row| row.id.to_string()).collect();
        let batch = Batch {
            accounts: self.rows.iter().map(to_wire).collect::<Result<_, _>>()?,
            routes: self.routes.clone(),
            rotation: self
                .original_rotation
                .members
                .iter()
                .filter(|member| ids.contains(&member.id))
                .cloned()
                .collect(),
        };
        // Bound the response including the metadata envelope.
        if zeroize::Zeroizing::new(serde_json::to_vec(&batch).map_err(|_| handoff::INVALID)?).len()
            > handoff::MAX_BYTES - 1024
        {
            return Err(handoff::INVALID);
        }
        Ok(batch)
    }
}

fn to_wire(row: &Account) -> Result<handoff::Account, &'static str> {
    let grant = row.stored_credential().ok_or(handoff::UNSUPPORTED)?;
    // Legacy slots can derive the login email from the ID token. Only merge
    // the authored notes there; modern slots have a separately editable copy.
    let grant = if row.operating.secret.is_none() && row.login_notes.is_empty() {
        grant
    } else {
        grant
            .replace_login_notes(row.login_notes.as_notes())
            .map_err(|_| handoff::INVALID)?
    };
    let grant = grant
        .for_handoff(&handoff::desktop_id(row.id))
        .map_err(|_| handoff::INVALID)?;
    let op = &row.operating;
    Ok(handoff::Account {
        id: row.id,
        label: row.label.clone(),
        credential: ProtectedText::new(grant.to_secret_json().map_err(|_| handoff::INVALID)?),
        proxy: op
            .proxy
            .as_ref()
            .map(|value| ProtectedText::new(value.0.clone())),
        note: (!row.note.is_empty()).then(|| ProtectedText::new(row.note.clone())),
        imported_proxy_endpoint: row.imported_proxy_endpoint.clone(),
        created_at_ms: row.created_ms,
        authorized_at_ms: row.authorized_ms.ok_or(handoff::UNSUPPORTED)?,
        enabled: op.enabled,
        in_pool: op.in_pool,
        draining: op.member_rules.draining,
        auth: op.auth,
        health: op.health,
        last_error: op.last_error.clone(),
        models: op.models.clone(),
        allowed_models: op.allowed_models.clone(),
        excluded_models: op.member_rules.excluded_models.iter().cloned().collect(),
        purchase_cost_micro_usd: op.member_rules.purchase_cost_micro_usd,
        sale_pricing: op.member_rules.sale_pricing.clone(),
        quota: op.quota.clone(),
        quota_limits: op.quota_limits,
        subscription: op.subscription.clone(),
        desktop: op.desktop_settings.clone(),
    })
}

fn from_wire(row: &handoff::Account) -> Result<Account, &'static str> {
    let binding = Uuid::new_v4();
    let grant = row
        .grant()?
        .for_handoff(&binding.to_string())
        .map_err(|_| handoff::INVALID)?;
    Ok(Account {
        id: row.id,
        identity: handoff::identity(&grant).ok_or(handoff::INVALID)?,
        label: row.label.clone(),
        method: grant.oauth_client_kind(),
        plan: row
            .subscription
            .plan_type
            .clone()
            .or_else(|| grant.plan_type().map(str::to_owned)),
        registration: grant.siwc_registration().cloned(),
        credential: None,
        note: row
            .note
            .as_ref()
            .map_or_else(String::new, |value| value.expose().to_owned()),
        imported_proxy_endpoint: row.imported_proxy_endpoint.clone(),
        login_notes: grant.login_notes().into(),
        created_ms: row.created_at_ms,
        authorized_ms: Some(row.authorized_at_ms),
        trash: None,
        operating: store::Operating {
            binding,
            models: row.models.clone(),
            enabled: row.enabled,
            in_pool: false,
            proxy: row
                .proxy
                .as_ref()
                .map(|value| store::Secret(value.expose().to_owned())),
            quota: row.quota.clone(),
            quota_limits: row.quota_limits,
            allowed_models: row.allowed_models.clone(),
            desktop_settings: row.desktop.clone(),
            subscription: row.subscription.clone(),
            auth: row.auth,
            health: row.health,
            last_error: row.last_error.clone(),
            secret: Some(store::Secret(
                grant.to_secret_json().map_err(|_| handoff::INVALID)?,
            )),
            member_rules: store::MemberRules {
                draining: row.draining,
                purchase_cost_micro_usd: row.purchase_cost_micro_usd,
                sale_pricing: row.sale_pricing.clone(),
                excluded_models: row.excluded_models.iter().cloned().collect(),
                ..Default::default()
            },
            ..Default::default()
        },
    })
}

fn error(code: &'static str) -> http::Rejection {
    http::error(
        StatusCode::CONFLICT,
        code,
        "The account move cannot proceed.",
    )
    .into()
}

#[cfg(test)]
mod tests;
