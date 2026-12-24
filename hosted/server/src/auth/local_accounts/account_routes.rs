use super::{
    App, Workspace, authorize, busy, http, not_found, pool, storage_error,
    store::{Account, Store},
};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;
use zenith_relay_core::{
    accounts::{
        AccountRouteGroup, AccountRouteIdentity, AccountRouteScope, FreshCardLogin,
        associate_account_route_groups, decode_unverified_jwt_payload, normalize_login_email,
        select_account_route_group,
    },
    providers::chatgpt::OAuthClientKind,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Select {
    revision: Uuid,
    method: OAuthClientKind,
    rules_revision: Option<Uuid>,
    operation_id: Option<Uuid>,
}

fn missing() -> Response {
    http::error(
        StatusCode::NOT_FOUND,
        "local_account_route_missing",
        "This sign-in method is not saved on the account.",
    )
}

fn ambiguous() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_route_ambiguous",
        "More than one saved sign-in matches this method.",
    )
}

fn unverified() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_route_unverified",
        "Sign in on the current account before connecting another method.",
    )
}

fn identity(row: &Account) -> Option<AccountRouteIdentity<OAuthClientKind>> {
    // An import is a reference only. Read the original provider login from the
    // protected successful exchange, never from the title, notes or import.
    row.authorized_ms?;
    let grant = row.stored_credential()?;
    let original_login_email = grant
        .id_token()
        .and_then(decode_unverified_jwt_payload::<serde_json::Value>)
        .and_then(|claims| normalize_login_email(claims.get("email")?.as_str()?));
    grant.provider_account_id()?;
    grant.provider_user_id()?;
    (grant.oauth_client_kind() == row.method).then(|| grant.route_identity(original_login_email))
}

type Identities = HashMap<String, AccountRouteIdentity<OAuthClientKind>>;

fn collect_identities(accounts: &[Account]) -> Identities {
    accounts
        .iter()
        .filter(|row| row.trash.is_none())
        .filter_map(|row| identity(row).map(|facts| (row.id.to_string(), facts)))
        .collect()
}

fn associate(
    routes: &[AccountRouteGroup],
    current: &str,
    next: &str,
    identities: &Identities,
) -> Result<AccountRouteGroup, &'static str> {
    let group = associate_account_route_groups(
        routes,
        current,
        next,
        |id| {
            identities
                .get(id)
                .ok_or("A saved sign-in needs verification")
        },
        |error| error,
    )?;
    let mut methods = Vec::new();
    for id in &group.account_ids {
        let method = identities[id].client_kind;
        if methods.contains(&method) {
            return Err("This account already has a connection of this type");
        }
        methods.push(method);
    }
    Ok(group)
}

fn replace_group(groups: &[AccountRouteGroup], group: AccountRouteGroup) -> Vec<AccountRouteGroup> {
    let mut groups: Vec<_> = groups
        .iter()
        .filter(|old| !old.account_ids.iter().any(|id| group.contains(id)))
        .cloned()
        .collect();
    groups.push(group);
    groups
}

fn retain_notes(group: &mut AccountRouteGroup, accounts: &[Account], preferred: &Account) {
    if group.notes_account_id.is_none() {
        let owner = if preferred.login_notes.is_empty() {
            group
                .account_ids
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .filter_map(|id| accounts.iter().find(|row| row.id == id))
                .find(|row| !row.login_notes.is_empty())
                .unwrap_or(preferred)
        } else {
            preferred
        };
        group.notes_account_id = Some(owner.id.to_string());
    }
}

// A saved member needs no new grant or identity comparison. Explicit selection
// can also merge a separate, uniquely matching card.
pub(super) fn selection(
    store: &Store,
    current: &Account,
    method: OAuthClientKind,
) -> http::ResponseResult<Option<AccountRouteGroup>> {
    let id = current.id.to_string();
    let scope = AccountRouteScope::resolve(&store.routes, &id);
    if scope.selected_id() != id {
        return Err(pool::changed().into());
    }
    if let Some(member) = scope
        .connection_ids()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .filter_map(|id| store.active_account(id))
        .find(|row| row.method == method)
    {
        return select_account_route_group(&store.routes, &id, &member.id.to_string(), false)
            .map(Some)
            .map_err(|_| pool::changed().into());
    }
    let identities = collect_identities(&store.accounts);
    if scope
        .connection_ids()
        .any(|id| !identities.contains_key(id))
    {
        return Err(unverified().into());
    }
    let mut matches = store
        .accounts
        .iter()
        .filter(|row| row.method == method && row.trash.is_none())
        .filter_map(|row| associate(&store.routes, &id, &row.id.to_string(), &identities).ok());
    let group = matches.next();
    if matches.next().is_some() {
        return Err(ambiguous().into());
    }
    Ok(group)
}

pub(super) fn link_signed_in(
    store: &Store,
    accounts: &mut [Account],
    anchor: Uuid,
    next: Uuid,
    completion: Option<(Uuid, std::time::Instant)>,
) -> Option<AccountRouteGroup> {
    let source = store.active_account(anchor)?;
    let proxy = &source.operating.proxy;
    let candidate = accounts.iter_mut().find(|row| row.id == next)?;
    let mut scoped = None;
    let (left, right) = (anchor.to_string(), next.to_string());
    if let Some(prior) = store.active_account(next) {
        if prior.operating.proxy.as_ref().map(|secret| &secret.0)
            != proxy.as_ref().map(|secret| &secret.0)
            || prior.operating.proxy_id != source.operating.proxy_id
            || prior.authorized_ms.is_some()
                && !identity(prior)?.same_connection(&identity(candidate)?)
        {
            return None;
        }
    } else {
        // A new grant continues to use the route on which it was authorized.
        candidate.operating.proxy.clone_from(proxy);
        candidate.operating.proxy_id = source.operating.proxy_id;
    }
    // The proof is from this exchange, never the previous saved grant.
    if let Some((revision, completed)) = completion
        && source.method == OAuthClientKind::Siwc
        && !source.needs_sign_in(super::now_ms())
        && source
            .stored_credential()?
            .siwc_registration()
            .is_some_and(|r| !r.requires_reauthentication)
        && matches!(
            candidate.method,
            OAuthClientKind::ExcelBps | OAuthClientKind::Codex
        )
        && candidate.stored_credential()?.has_oauth()
        && store
            .active_account(next)
            .is_none_or(|old| old.operating.binding != candidate.operating.binding)
    {
        scoped = Some(FreshCardLogin {
            source: (left.as_str(), revision),
            destination: (right.as_str(), candidate.operating.binding),
            completed,
        });
    }
    let binding = candidate.operating.binding;
    let identities = collect_identities(accounts);
    if let Some(proof) = scoped
        && let Some(group) = proof.link(
            &store.routes,
            (&left, source.operating.revision, identities.get(&left)?),
            (&right, binding, identities.get(&right)?),
        )
    {
        return Some(group);
    }
    associate(&store.routes, &left, &right, &identities).ok()
}

/// Find an unambiguous proposal using the same candidate logic as explicit
/// selection. A proposal alone is never authority for an automatic link.
fn propose_first_link(
    store: &Store,
    accounts: &[Account],
    id: Uuid,
    now: u64,
) -> Option<Vec<AccountRouteGroup>> {
    let signed_in = accounts.iter().find(|row| row.id == id)?;
    let id = id.to_string();
    // Only attach a newly verified standalone grant. A pool member or an
    // already linked account must not change its saved route on reauth.
    if signed_in.operating.in_pool
        || store
            .active_account(signed_in.id)
            .is_some_and(|row| row.authorized_ms.is_some())
        || AccountRouteGroup::containing(&store.routes, &id).is_some()
    {
        return None;
    }
    let identities = collect_identities(accounts);
    let mut matches = accounts
        .iter()
        .filter(|row| row.method != signed_in.method && row.trash.is_none())
        .filter_map(|row| {
            let anchor = row.id.to_string();
            associate(&store.routes, &anchor, &id, &identities)
                .ok()
                .map(|group| (row, anchor, group))
        });
    let (anchor, anchor_id, mut group) = matches.next()?;
    // Check both directions, including another registration of this method.
    if matches.next().is_some()
        || accounts.iter().any(|row| {
            row.id != signed_in.id
                && row.method == signed_in.method
                && associate(&store.routes, &anchor_id, &row.id.to_string(), &identities).is_ok()
        })
    {
        return None;
    }
    if anchor.operating.in_pool
        || anchor.state(now) == "connected"
        || signed_in.state(now) != "connected"
    {
        group.selected_account_id = anchor_id;
    }
    retain_notes(&mut group, accounts, anchor);
    Some(replace_group(&store.routes, group))
}

pub(super) fn reconcile_first_sign_in(
    store: &Store,
    accounts: &[Account],
    id: Uuid,
    now: u64,
) -> Option<Vec<AccountRouteGroup>> {
    let proposed = propose_first_link(store, accounts, id, now)?;
    let group = AccountRouteGroup::containing(&proposed, &id.to_string())?;
    let principal = |id| {
        let row = accounts
            .iter()
            .find(|row| row.id == id && row.trash.is_none())?;
        row.authorized_ms?;
        row.stored_credential()?.signed_in_principal()
    };
    let expected = principal(id)?;
    for member in &group.account_ids {
        let other = Uuid::parse_str(member).ok()?;
        if other != id && principal(other)? != expected {
            return None;
        }
    }
    Some(proposed)
}

pub(super) fn commit(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    accounts: Vec<Account>,
    current: Uuid,
    group: AccountRouteGroup,
) -> http::ResponseResult<Uuid> {
    let (selected, change) = prepare_route(store, accounts, current, group)?;
    let _guards = change
        .ids
        .iter()
        .map(|id| workspace.pool.auth.host.try_lock_account(*id))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(busy)?;
    workspace.pool.commit_routes(
        store,
        change.accounts,
        &change.ids,
        change.routes.ok_or_else(storage_error)?,
    )?;
    Ok(selected)
}

fn prepare_route(
    store: &Store,
    mut accounts: Vec<Account>,
    current: Uuid,
    mut group: AccountRouteGroup,
) -> http::ResponseResult<(Uuid, pool::operations::Change)> {
    let selected = Uuid::parse_str(&group.selected_account_id).map_err(|_| storage_error())?;
    let members = group
        .account_ids
        .iter()
        .map(|id| Uuid::parse_str(id))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| storage_error())?;
    let relevant = |row: &&Account| members.contains(&row.id) && row.trash.is_none();
    let source = accounts
        .iter()
        .find(|row| row.id == current && row.trash.is_none())
        .ok_or_else(not_found)?;
    let other_member = accounts
        .iter()
        .filter(relevant)
        .find(|row| row.operating.in_pool);
    let in_pool = other_member.is_some();
    let policy = if source.operating.in_pool {
        source
    } else {
        other_member.unwrap_or(source)
    };
    let (enabled, draining, purchase_cost) = (
        policy.operating.enabled,
        policy.operating.member_rules.draining,
        policy.operating.member_rules.purchase_cost_micro_usd,
    );
    retain_notes(&mut group, &accounts, source);
    for row in accounts.iter_mut().filter(|row| members.contains(&row.id)) {
        // Only card-level state moves. Models, quota, proxy and credentials
        // stay on their own route. Old card actions must see a stale revision.
        row.operating.in_pool = row.id == selected && in_pool;
        if row.id == selected {
            row.operating.enabled = enabled;
            row.operating.member_rules.draining = draining;
            row.operating.member_rules.purchase_cost_micro_usd = purchase_cost;
        }
        row.operating.revision = Uuid::new_v4();
    }
    let routes = replace_group(&store.routes, group);
    Ok((
        selected,
        pool::operations::Change::new(store, accounts, members, Some(routes)),
    ))
}

pub(super) async fn select(
    State(app): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(input): http::JsonInput<Select>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&app, &headers, true).await?;
    if input.operation_id.is_some() && input.rules_revision.is_none() {
        return Err(super::invalid().into());
    }
    let identity = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        pool::operations::Identity::new(
            &store,
            input.operation_id,
            (
                "route",
                id,
                input.revision,
                input.rules_revision,
                input.method,
            ),
        )?
    };
    pool::operations::execute(&app, &workspace, &tag, identity, move |store| {
        prepare_selection(store, id, input)
    })
    .await
}

#[cfg(test)]
fn apply_selection(
    workspace: &Arc<Workspace>,
    id: Uuid,
    input: Select,
) -> http::ResponseResult<()> {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let change = prepare_selection(&store, id, input)?;
    if let Some(routes) = change.routes {
        workspace
            .pool
            .commit_routes(&mut store, change.accounts, &change.ids, routes)?;
        pool::reconcile_refresh(workspace, &store);
    }
    Ok(())
}

fn prepare_selection(
    store: &Store,
    id: Uuid,
    input: Select,
) -> http::ResponseResult<pool::operations::Change> {
    if !store.auth.account(input.method) {
        return Err(missing().into());
    }
    let current = store.active_account(id).ok_or_else(not_found)?;
    if input.revision != current.operating.revision
        || !store.is_selected(id)
        || input
            .rules_revision
            .is_some_and(|revision| revision != current.operating.member_rules.revision)
    {
        return Err(pool::changed().into());
    }
    if current.method == input.method {
        return Ok(pool::operations::Change::new(
            store,
            store.accounts.clone(),
            vec![id],
            None,
        ));
    }
    let group = selection(store, current, input.method)?.ok_or_else(missing)?;
    prepare_route(store, store.accounts.clone(), id, group).map(|(_, change)| change)
}

#[cfg(test)]
mod tests;
