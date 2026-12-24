use super::super::{MemberStatuses, resources, rotation};
use super::*;
use crate::inference::account_rotation::{CreditReading, Policy, Reading, WindowReader};
use std::collections::BTreeMap;
use zenith_relay_core::{
    CandidateQuota, CandidateQuotaState,
    scheduler::{QUOTA_STALE_AFTER_MS, account_member_key},
};

#[derive(Serialize)]
pub(super) struct Member {
    pub(super) physical: Uuid,
    policy: Policy,
    pub(super) routes: BTreeMap<String, Uuid>,
    pub(super) ready: Vec<Uuid>,
    busy: Vec<Uuid>,
}

pub(super) fn snapshot(
    bridge: &Bridge,
    store: &Store,
    runtime: &MemberStatuses,
) -> http::ResponseResult<Vec<Member>> {
    use sale_pricing::Membership;
    let signing = store.supply_key();
    let now = now_ms();
    let inventory = rotation::inventory(&store.accounts, &store.routes);
    let rotation = inventory.reconcile(store.pool_routing.as_ref());
    rotation
        .validate_activation()
        .map_err(|_| storage_error())?;
    let mode = rotation.mode.runtime_mode().ok_or_else(storage_error)?;
    let mut resources = resources::project(store, now);
    let by_card = inventory.selected_by_card();
    let mut members = Vec::new();
    for (rank, member) in rotation.members.iter().enumerate() {
        let row = by_card.get(&member.id).ok_or_else(storage_error)?;
        let id = &row.operating.binding.to_string();
        let mut routes = BTreeMap::new();
        let mut ready = Vec::new();
        let mut busy = Vec::new();
        let membership = sale_pricing::membership(store, row, runtime, now);
        for model in Bridge::supported_models(row) {
            let state = membership(&model_id_key(model));
            if matches!(state, Membership::Absent) {
                continue;
            }
            let source = bridge.source(&signing, row, model);
            routes.insert(model.to_owned(), source);
            if matches!(state, Membership::Ready) {
                ready.push(source);
            }
            if matches!(state, Membership::Busy) {
                busy.push(source);
            }
        }
        if routes.is_empty() {
            continue;
        }
        let state =
            CandidateQuotaState::from_snapshot(&row.operating.quota, now, QUOTA_STALE_AFTER_MS);
        let windows = state.quota_limit_evidence;
        let mut readers = Vec::new();
        let quota = match state.quota {
            CandidateQuota::Available(remaining) => {
                state.updated_at_ms.map(|observed_ms| Reading {
                    remaining,
                    observed_ms,
                    reader: None,
                    valid_until_ms: None,
                    block_when_exhausted: false,
                    expected_reset_at_ms: None,
                })
            }
            CandidateQuota::Unknown if !windows.has_reported_base_quota() => {
                // The core breaks equal reader ranks by source id. Preserve that
                // order without disclosing the original ids to the workers.
                let mut linked = resources
                    .linked_quota_limit_readers
                    .remove(id)
                    .unwrap_or_default();
                linked.sort_by(|a, b| a.source_account_id.cmp(&b.source_account_id));
                for row in linked {
                    readers.push(WindowReader {
                        reader: opaque_id(&signing, "reader", &row.source_account_id),
                        windows: row.windows,
                        excel_bps: row.authoritative,
                        expires_at_ms: row.windows.source_expires_at_ms().unwrap_or(u64::MAX),
                    });
                }
                resources.quota_references.remove(id).map(|reference| {
                    let reader = &reference.source_account_id;
                    Reading {
                        remaining: reference.remaining_basis_points,
                        observed_ms: reference.observed_at_ms,
                        reader: Some(opaque_id(&signing, "reader", reader)),
                        valid_until_ms: reference.valid_until_ms,
                        block_when_exhausted: reference.block_when_exhausted,
                        expected_reset_at_ms: reference.expected_reset_at_ms,
                    }
                })
            }
            _ => None,
        };
        let credits = (state.quota == CandidateQuota::CreditFallback).then_some(CreditReading {
            remaining: state.provider_credits_micro_units,
            unlimited: state.provider_credits_unlimited,
            observed_ms: state.provider_credits_observed_at_ms,
            reset_at_ms: state.reset_at_ms,
        });
        let live = runtime.get(&account_member_key(id));
        members.push(Member {
            // A replacement grant changes source and dispatch proof, but
            // must drain any old requests on the same account card.
            physical: opaque_id(&signing, "capacity", &member.id),
            routes,
            ready,
            busy,
            policy: Policy {
                mode,
                priority: -(rank as i32),
                weight: member.weight,
                slots: live.map_or(1, |m| m.dispatch_slots.max(1)),
                rpm: member.requests_per_minute,
                affinity_work: live.map_or(0, |m| m.affinity_work),
                quota,
                credits,
                windows,
                readers,
                limits: row.operating.quota_limits,
                provider_budget: None,
                deadline: resources.spend_deadlines.remove(id),
            },
        });
    }
    Ok(members)
}

pub(super) async fn publish<'e>(
    bridge: &Bridge,
    workspace: &Workspace,
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> http::ResponseResult<()> {
    let members = workspace.with_member_view(
        zenith_relay_core::GatewayRuntime::candidate_runtime_statuses,
        |store, runtime| snapshot(bridge, store, runtime),
    )?;
    write(bridge, &members, db).await
}

pub(super) async fn write<'e>(
    bridge: &Bridge,
    members: &[Member],
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> http::ResponseResult<()> {
    sqlx::query("SELECT relay_hosted.refresh_local_account_supply($1,$2::jsonb)")
        .bind(&bridge.origin)
        .bind(sqlx::types::Json(members))
        .execute(db)
        .await
        .map_err(|error| {
            if error.as_database_error().is_some_and(|db| {
                db.code().as_deref() == Some("RH007") && db.message() == "capacity"
            }) {
                publication::full()
            } else {
                storage_error()
            }
        })?;
    Ok(())
}
