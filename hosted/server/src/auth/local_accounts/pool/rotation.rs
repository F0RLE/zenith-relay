use super::{
    Account, AccountRouteGroup, App, Store, Uuid, Workspace, authorize, http, invalid, now_ms,
    storage_error,
};
use crate::auth::local_accounts::{
    AccountCards, PoolMemberStatus, display_label, pool_status, store::MAX_ACCOUNTS,
};
use axum::{
    Router,
    extract::{DefaultBodyLimit, RawQuery, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use zenith_relay_core::{
    GatewayRuntime, PoolMemberKind, PoolRoutingMember, PoolRoutingPolicy,
    protocol::DEFAULT_MAX_RETRY_CANDIDATES, scheduler::account_member_key,
};

pub(in crate::auth::local_accounts) fn routes() -> Router<App> {
    Router::new().route(
        "/api/hosted/v1/admin/local-accounts/rotation",
        get(read)
            .put(change)
            .layer(DefaultBodyLimit::max(256 * 1024)),
    )
}

pub(in crate::auth::local_accounts) fn valid(policy: &PoolRoutingPolicy) -> bool {
    policy.members.len() <= MAX_ACCOUNTS
        && policy.supply == zenith_relay_core::PoolSupply::Mixed
        && policy.validate_activation().is_ok()
        && policy.members.iter().all(|row| {
            row.kind == PoolMemberKind::Account
                && Uuid::parse_str(&row.id).is_ok_and(|id| !id.is_nil() && id.to_string() == row.id)
        })
}

struct Member<'a> {
    card: &'a Account,
    route: &'a Account,
}

pub(in crate::auth::local_accounts) struct Inventory<'a>(Vec<Member<'a>>);

pub(in crate::auth::local_accounts) fn inventory<'a>(
    accounts: &'a [Account],
    routes: &'a [AccountRouteGroup],
) -> Inventory<'a> {
    Inventory(
        AccountCards::new(accounts, routes)
            .iter()
            .filter_map(|(card, route, _)| {
                (route.trash.is_none() && route.operating.in_pool).then_some(Member { card, route })
            })
            .collect(),
    )
}

impl<'a> Inventory<'a> {
    pub(super) fn selected_by_card(&self) -> std::collections::BTreeMap<String, &'a Account> {
        self.0
            .iter()
            .map(|row| (row.card.id.to_string(), row.route))
            .collect()
    }

    pub(in crate::auth::local_accounts) fn reconcile(
        &self,
        saved: Option<&PoolRoutingPolicy>,
    ) -> PoolRoutingPolicy {
        saved.unwrap_or(&PoolRoutingPolicy::default()).reconcile(
            self.0
                .iter()
                .map(|row| PoolRoutingMember {
                    kind: PoolMemberKind::Account,
                    id: row.card.id.to_string(),
                    weight: 1,
                    max_concurrency: 0,
                    requests_per_minute: 0,
                })
                .collect(),
        )
    }

    /// Policies follow the account card, not an individual login or token generation.
    pub(super) fn for_runtime(
        &self,
        saved: &PoolRoutingPolicy,
    ) -> Result<PoolRoutingPolicy, &'static str> {
        let ids = self
            .0
            .iter()
            .map(|row| {
                (
                    (PoolMemberKind::Account, row.card.id.to_string()),
                    row.route.operating.binding.to_string(),
                )
            })
            .collect();
        let mut policy = saved.clone();
        policy.remap_member_ids(&ids)?;
        policy.validate_activation()?;
        Ok(policy)
    }

    /// Validate the runtime mapping before the inventory is persisted.
    pub(in crate::auth::local_accounts) fn prepare(
        &self,
        saved: Option<&PoolRoutingPolicy>,
    ) -> Result<(Option<PoolRoutingPolicy>, PoolRoutingPolicy), &'static str> {
        let policy = self.reconcile(saved);
        let live = self.for_runtime(&policy)?;
        Ok((saved.map(|_| policy), live))
    }
}

pub(super) fn publish(runtime: &GatewayRuntime, policy: PoolRoutingPolicy) {
    runtime
        .set_pool_routing_policy(policy, DEFAULT_MAX_RETRY_CANDIDATES)
        .expect("validated local account rotation policy");
}

#[derive(Serialize)]
struct MemberView<'a> {
    id: Uuid,
    label: Cow<'a, str>,
    status: PoolMemberStatus,
    #[serde(flatten)]
    load: Option<MemberLoad>,
}

#[derive(Serialize)]
struct MemberLoad {
    active: u32,
    slots: u32,
    pressure: Option<&'static str>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    revision: String,
    rpm_supported: bool,
    policy: PoolRoutingPolicy,
    members: Vec<MemberView<'a>>,
}

fn snapshot<'a>(
    store: &'a Store,
    runtime: &super::MemberStatuses,
) -> http::ResponseResult<Snapshot<'a>> {
    let inventory = inventory(&store.accounts, &store.routes);
    let policy = inventory.reconcile(store.pool_routing.as_ref());
    let now = now_ms();
    let members = inventory
        .0
        .into_iter()
        .map(|Member { card, route }| {
            let key = account_member_key(&route.operating.binding.to_string());
            let state = runtime.get(&key);
            MemberView {
                id: card.id,
                label: display_label(&card.label),
                status: pool_status(route, route.state(now), state, now),
                load: state.map(|m| MemberLoad {
                    active: m.active_request_count,
                    slots: m.dispatch_slots,
                    pressure: if m.available {
                        None
                    } else if m.minute_wait {
                        Some("minute")
                    } else if m.quota_wait || m.linked_quota_wait || m.all_models_have_retry {
                        Some("provider")
                    } else if m.runtime_wait {
                        Some("server")
                    } else if m.capacity_wait {
                        Some("account")
                    } else {
                        None
                    },
                }),
            }
        })
        .collect();
    Ok(Snapshot {
        revision: revision(&policy)?,
        rpm_supported: true,
        policy,
        members,
    })
}

fn revision(policy: &PoolRoutingPolicy) -> http::ResponseResult<String> {
    let canonical = serde_json::to_vec(policy).map_err(|_| storage_error())?;
    Ok(hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        &canonical,
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    expected_revision: String,
    policy: PoolRoutingPolicy,
}

async fn read(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, false).await?;
    if query.is_some() {
        return Err(invalid().into());
    }
    workspace.with_member_view(
        GatewayRuntime::candidate_runtime_statuses,
        |store, runtime| Ok(http::success(snapshot(store, runtime)?)),
    )
}

async fn change(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Change>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, true).await?;
    if query.is_some() {
        return Err(invalid().into());
    }
    let revision = save(&workspace, input)?;
    super::supply::renew(&workspace).await?;
    Ok(http::success(serde_json::json!({"revision": revision})))
}

fn save(workspace: &Workspace, input: Change) -> http::ResponseResult<String> {
    if !valid(&input.policy)
        || input.expected_revision.len() != 64
        || !input
            .expected_revision
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid().into());
    }
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let inventory = inventory(&store.accounts, &store.routes);
    let current = inventory.reconcile(store.pool_routing.as_ref());
    if input.policy == current {
        return revision(&current); // The same write can be retried after a lost reply.
    }
    if input.expected_revision != revision(&current)? {
        return Err(http::error(
            StatusCode::CONFLICT,
            "pool_rotation_changed",
            "Reload the current rotation policy.",
        )
        .into());
    }
    input
        .policy
        .validate_update(&current, Some(&current))
        .map_err(|_| invalid())?;
    let policy = inventory
        .for_runtime(&input.policy)
        .map_err(|_| storage_error())?;
    let saved_revision = revision(&input.policy)?;
    store
        .save_pool_routing(input.policy)
        .map_err(|_| storage_error())?;
    publish(&workspace.pool.runtime(), policy);
    Ok(saved_revision)
}

#[cfg(test)]
mod tests;
