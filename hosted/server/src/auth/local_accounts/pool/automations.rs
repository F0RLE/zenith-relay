use super::{
    Account, AccountRouteGroup, EligibleAccount, GatewayRuntime, POOL_KEY, Store, Target,
    Workspace, connected_grant, health, http, linked_quota_reader, member_rules, now_ms, refresh,
    storage_error,
};
use crate::auth::local_accounts::{automations::Automations, display_label};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use uuid::Uuid;
use zenith_relay_core::{
    accounts::linked_quota::{QuotaReader, uses_linked_quota},
    accounts::{AccountAuthMode, AccountIdentity, AccountRecord, AccountRouteScope},
    automations::{
        WakeAdapterPolicy, WakeCompletion, WakeCompletionOutcome, WakeModelInventory, WakePermit,
        WakeQuotaObservation, WakeTrigger, WakeVerificationOutcome, fresh_full_primary,
        full_primary_transition, reset_resources, select_automation_route, verify_wake_countdown,
        wake_quota_reader_rank,
    },
    gateway::{AccountWakeRequest, account_wake_retry_delay_ms, execute_account_wake},
    is_image_model_id, model_id_key,
    providers::chatgpt::connector::reset_credits::supports_reset_credits,
    quota::{QuotaSpendDeadline, QuotaTransition, QuotaWindow, QuotaWindowKind},
    scheduler::refresh::RefreshKind,
};

#[cfg(test)]
mod tests;
mod weekly;

pub(super) struct Service {
    wake: Arc<Notify>,
    resets: mpsc::Sender<weekly::Observation>,
    receiver: Mutex<Option<mpsc::Receiver<weekly::Observation>>>,
}

impl Default for Service {
    fn default() -> Self {
        let (resets, receiver) = mpsc::channel(super::super::store::MAX_ACCOUNTS);
        Self {
            wake: Arc::default(),
            resets,
            receiver: Mutex::new(Some(receiver)),
        }
    }
}

fn wake_models(row: &Account) -> impl Iterator<Item = &str> {
    member_rules::models(row).filter(|id| {
        !is_image_model_id(id)
            && !row
                .operating
                .member_rules
                .excluded_models
                .contains(&model_id_key(id))
    })
}

fn record(row: &Account) -> AccountRecord {
    let id = row.id.to_string();
    let op = &row.operating;
    AccountRecord {
        identity: AccountIdentity {
            stable_index: id.clone(),
            identity_hash: id.clone(),
            organization_hash: None,
        },
        id,
        label: String::new(),
        auth_mode: AccountAuthMode::OAuth,
        auth_state: op.auth,
        health: op.health,
        source_id: String::new(),
        secret_refs: Vec::new(),
        subscription: op.subscription.clone(),
        quota: op.quota.clone(),
        token_generation: 0,
        token_updated_at_ms: None,
        tags: BTreeSet::new(),
        enabled: op.enabled,
        in_pool: op.in_pool,
        draining: op.member_rules.draining,
        created_at_ms: row.created_ms,
        last_used_at_ms: None,
        last_error_code: op.last_error.clone(),
        validation_url: None,
    }
}

fn reset_capable(row: &Account, now: u64) -> bool {
    supports_reset_credits(row.method)
        && !row.operating.subscription.is_expired_or_forbidden(now)
        && connected_grant(row, now).is_some()
}

fn wake_reader<'a>(store: &'a Store, member: &'a Account, now: u64) -> Option<&'a Account> {
    if member.operating.subscription.is_expired_or_forbidden(now) {
        return None;
    }
    if !uses_linked_quota(member.method) {
        return super::native_quota_reader(member, now).map(|_| member);
    }
    if !super::can_admit(member, now) {
        return None;
    }
    store
        .route_ids(member.id)
        .filter_map(|id| store.active_account(id))
        .filter(|row| {
            store.auth.account(row.method)
                && linked_quota_reader(row, now).is_some()
                && health(row).is_eligible()
                && !row.operating.subscription.is_expired_or_forbidden(now)
        })
        .min_by_key(|row| {
            (
                wake_quota_reader_rank(
                    &row.operating.quota,
                    QuotaReader::from(row.method) == QuotaReader::SharedLimit,
                ),
                row.id,
            )
        })
}

fn available_member(store: &Store, row: &Account, now: u64) -> bool {
    store.auth.account(row.method)
        && store.is_selected(row.id)
        && row.operating.in_pool
        && row.operating.enabled
        && !row.operating.member_rules.draining
        && connected_grant(row, now).is_some()
}

pub(in crate::auth::local_accounts) fn accounts(store: &Store) -> Vec<EligibleAccount<'_>> {
    let now = now_ms();
    let records = reset_inventory(store);
    let weekly: BTreeSet<_> = reset_targets(store, &records, now)
        .map(|target| target.selected.id.as_str())
        .collect();
    store
        .accounts
        .iter()
        .filter(|row| row.trash.is_none() && available_member(store, row, now))
        .map(|row| {
            let id = row.id.to_string();
            let scope = AccountRouteScope::resolve(&store.routes, &id);
            let card = scope
                .connection_ids()
                .next()
                .and_then(|id| store.active_account(Uuid::parse_str(id).ok()?))
                .unwrap_or(row);
            EligibleAccount {
                id: row.id,
                name: display_label(&card.label),
                models: if wake_reader(store, row, now).is_some() {
                    wake_models(row).collect()
                } else {
                    Vec::new()
                },
                weekly: weekly.contains(id.as_str()),
            }
        })
        .collect()
}

fn reset_inventory(store: &Store) -> Vec<AccountRecord> {
    store
        .accounts
        .iter()
        .filter(|row| row.trash.is_none())
        .map(record)
        .collect()
}

fn reset_targets<'a>(
    store: &'a Store,
    records: &'a [AccountRecord],
    now: u64,
) -> impl Iterator<Item = reset_resources::ResetTarget<'a, AccountRecord>> + 'a {
    reset_resources::reset_targets(&store.routes, records, move |row, _| {
        Uuid::parse_str(&row.id)
            .ok()
            .and_then(|id| store.active_account(id))
            .is_some_and(|row| store.auth.account(row.method) && reset_capable(row, now))
    })
}

pub(super) fn apply_reset_budgets(
    store: &Store,
    deadlines: &mut BTreeMap<String, QuotaSpendDeadline>,
    now: u64,
) {
    let tasks = &store.automations.tasks;
    if deadlines.is_empty()
        || !tasks
            .iter()
            .any(|task| task.enabled && task.trigger == WakeTrigger::Weekly)
    {
        return;
    }
    let records = reset_inventory(store);
    reset_resources::apply_reset_budgets(
        deadlines,
        reset_targets(store, &records, now),
        tasks,
        now,
        |selected| {
            let row = store.active_account(Uuid::parse_str(&selected.id).ok()?)?;
            Some(row.operating.binding.to_string())
        },
    );
}

pub(in crate::auth::local_accounts) fn changed(workspace: &Workspace, store: &Store) {
    super::resources::publish(&workspace.pool.runtime(), store);
    if store.automations.tasks.iter().any(|task| task.enabled) {
        for row in store
            .accounts
            .iter()
            .filter(|row| row.trash.is_none() && super::supports_native_quota(row.method))
        {
            workspace.pool.refresh.mark_dirty(
                &refresh::identity(row.operating.revision),
                RefreshKind::Quota,
            );
        }
    }
    workspace.pool.automations.wake.notify_one();
}

pub(super) fn retarget(
    store: &Store,
    rows: &[Account],
    routes: &[AccountRouteGroup],
) -> http::ResponseResult<Automations> {
    let mut next = store.automations.clone();
    let now = now_ms();
    let revision = next
        .tasks
        .iter()
        .map(|task| task.updated_at_ms.saturating_add(1))
        .max()
        .unwrap_or(now)
        .max(now);
    for group in routes.iter().filter(|group| !store.routes.contains(group)) {
        let id = Uuid::parse_str(&group.selected_account_id).map_err(|_| storage_error())?;
        let row = rows
            .iter()
            .find(|row| row.id == id)
            .ok_or_else(storage_error)?;
        let models: Vec<_> = wake_models(row).map(str::to_owned).collect();
        select_automation_route(
            &mut next.tasks,
            &group.account_ids,
            &group.selected_account_id,
            &WakeModelInventory::new(&models, Default::default()),
            row.method,
            revision,
        )
        .map_err(|message| {
            http::error(
                axum::http::StatusCode::CONFLICT,
                "local_automation_route_conflict",
                message,
            )
        })?;
        for id in &group.account_ids {
            next.wake.remove_pending_for_account(id, now);
        }
    }
    Ok(next)
}

pub(super) fn natural_use(store: &mut Store, target: Target, at: u64) {
    if !store
        .automations
        .tasks
        .iter()
        .any(|task| task.enabled && task.trigger == WakeTrigger::QuotaFull)
    {
        return;
    }
    let mut next = store.automations.clone();
    if next
        .wake
        .mark_natural_use_for_account(&target.id.to_string(), at)
        != 0
    {
        let _ = store.save_automations(next);
    }
}

pub(super) fn observed(
    workspace: &Workspace,
    store: &mut Store,
    target: Target,
    edges: &[QuotaTransition],
) {
    let now = now_ms();
    if (store
        .automations
        .tasks
        .iter()
        .any(|task| task.enabled && task.trigger == WakeTrigger::Weekly)
        || store
            .automations
            .reset_markers
            .contains_key(&target.id.to_string()))
        && let Some(observation) = weekly::observe(store, target, now)
    {
        let _ = workspace.pool.automations.resets.try_send(observation);
    }
    if !store
        .automations
        .tasks
        .iter()
        .any(|task| task.enabled && task.trigger == WakeTrigger::QuotaFull)
    {
        return;
    }
    let Some(reader) = store
        .active_account(target.id)
        .filter(|row| row.operating.revision == target.revision)
    else {
        return;
    };
    let Some(member) = store
        .route_ids(reader.id)
        .find(|id| store.is_selected(*id))
        .and_then(|id| store.active_account(id))
        .filter(|row| available_member(store, row, now))
    else {
        return;
    };
    if wake_reader(store, member, now).is_none_or(|row| row.id != reader.id) {
        return;
    }
    let Some(window) = fresh_full_primary(&reader.operating.quota, now) else {
        return;
    };
    let Some(transition) = full_primary_transition(window, edges) else {
        return;
    };
    let selected = record(member);
    let policy =
        WakeAdapterPolicy::countdown([QuotaWindowKind::Primary].into(), wake_models(member));
    let runtime = workspace.pool.runtime();
    let last_natural_use_at_ms = last_used(&runtime, member).max(last_used(&runtime, reader));
    let mut next = store.automations.clone();
    for task in &next.tasks {
        next.wake.evaluate_with_quota(
            task,
            &selected,
            WakeQuotaObservation {
                reader_account_id: &reader.id.to_string(),
                window: Some(window),
                transition: &transition,
                last_natural_use_at_ms,
            },
            &policy,
            now,
        );
    }
    if next.wake.state() != store.automations.wake.state() && store.save_automations(next).is_ok() {
        workspace.pool.automations.wake.notify_one();
    }
}

fn last_used(runtime: &GatewayRuntime, account: &Account) -> Option<u64> {
    runtime.account_last_used_at_ms(&account.operating.binding.to_string())
}

pub(in crate::auth::local_accounts) fn start(workspace: &Arc<Workspace>) {
    let notify = workspace.pool.automations.wake.clone();
    let weak = Arc::downgrade(workspace);
    tokio::spawn(async move {
        loop {
            let Some(workspace) = weak.upgrade() else {
                break;
            };
            let due = workspace
                .store
                .lock()
                .ok()
                .and_then(|store| store.automations.wake.next_automatic_due());
            let now = now_ms();
            if due.is_some_and(|time| time <= now)
                && let Some(permit) = claim(&workspace, now)
            {
                let completion = run(&workspace, &permit).await;
                if let Ok(mut store) = workspace.store.lock() {
                    let mut next = store.automations.clone();
                    if next.wake.complete(permit, completion) {
                        let _ = store.save_automations(next);
                    }
                }
                continue;
            }
            drop(workspace);
            let delay = due.map_or(30_000, |at| {
                at.saturating_sub(now_ms()).clamp(1_000, 30_000)
            });
            tokio::select! {
                _ = notify.notified() => {},
                _ = tokio::time::sleep(Duration::from_millis(delay)) => {},
            }
        }
    });
    let Some(mut receive) =
        zenith_relay_core::poison::mutex(&workspace.pool.automations.receiver).take()
    else {
        return;
    };
    let weak = Arc::downgrade(workspace);
    tokio::spawn(async move {
        while let Some(target) = receive.recv().await {
            let Some(workspace) = weak.upgrade() else {
                break;
            };
            weekly::evaluate(&workspace, target).await;
        }
    });
}

fn claim(workspace: &Workspace, now: u64) -> Option<WakePermit> {
    let mut store = workspace.store.lock().ok()?;
    let mut next = store.automations.clone();
    let permit = next.wake.claim_due_automatic(now, 1).pop()?;
    store.save_automations(next).ok()?;
    Some(permit)
}

struct Dispatch {
    member: Target,
    reader: Target,
    binding: Uuid,
    baseline: QuotaWindow,
}

fn dispatch(
    store: &Store,
    runtime: &GatewayRuntime,
    permit: &WakePermit,
    now: u64,
) -> Option<Dispatch> {
    if !store.automations.wake.is_permit_active(permit) {
        return None;
    }
    let member = store.active_account(Uuid::parse_str(&permit.account_id).ok()?)?;
    let row = record(member);
    if !available_member(store, member, now)
        || !row.is_wake_eligible()
        || !store.automations.tasks.iter().any(|task| {
            task.id == permit.task_id
                && task.enabled
                && task.trigger == WakeTrigger::QuotaFull
                && task.account_selector.matches(&row)
        })
        || !wake_models(member).any(|id| id.eq_ignore_ascii_case(&permit.request.model_id))
    {
        return None;
    }
    let reader = wake_reader(store, member, now)?;
    let baseline = fresh_full_primary(&reader.operating.quota, now)?;
    if reader.id.to_string() != permit.verification.reader_id(&permit.account_id)
        || baseline.full_transition_fingerprint.as_deref() != Some(&permit.transition_fingerprint)
        || permit.verification.baseline_window.is_none()
        || permit.verification.has_natural_use_since_transition(
            last_used(runtime, member).max(last_used(runtime, reader)),
        )
    {
        return None;
    }
    Some(Dispatch {
        member: Target::from(member),
        reader: Target::from(reader),
        binding: member.operating.binding,
        baseline: baseline.clone(),
    })
}

async fn run(workspace: &Arc<Workspace>, permit: &WakePermit) -> WakeCompletion {
    let completion = |outcome, error_code| WakeCompletion {
        outcome,
        completed_at_ms: now_ms(),
        latency_ms: None,
        input_tokens: None,
        output_tokens: None,
        error_code,
    };
    let Some((runtime, send)) = workspace.store.lock().ok().and_then(|store| {
        let runtime = workspace.pool.runtime();
        let send = dispatch(&store, &runtime, permit, now_ms())?;
        Some((runtime, send))
    }) else {
        return completion(WakeCompletionOutcome::Skipped, None);
    };
    let response = execute_account_wake(
        runtime,
        AccountWakeRequest {
            local_key_id: POOL_KEY.into(),
            account_id: send.binding.to_string(),
            model_id: permit.request.model_id.clone(),
            output_token_cap: permit.request.output_token_cap,
        },
    )
    .await;
    let code = response
        .headers()
        .get("x-zenith-relay-error-category")
        .and_then(|value| value.to_str().ok())
        .and_then(zenith_relay_core::normalize_error_code);
    let retry_delay = account_wake_retry_delay_ms(&response);
    if !response.status().is_success()
        || axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .is_err()
    {
        let outcome = retry_delay.map_or(WakeCompletionOutcome::Failed, |retry_after_ms| {
            WakeCompletionOutcome::RetryableBeforeDispatch { retry_after_ms }
        });
        return completion(outcome, code);
    }
    let finished_at = now_ms();
    tokio::time::sleep(Duration::from_millis(permit.verification_delay_ms)).await;
    let current = workspace.store.lock().ok().is_some_and(|store| {
        store.automations.wake.is_permit_active(permit)
            && store.is_selected(send.member.id)
            && [&send.member, &send.reader].iter().all(|target| {
                store
                    .active_account(target.id)
                    .is_some_and(|row| row.operating.revision == target.revision)
            })
    });
    if !current {
        return completion(WakeCompletionOutcome::Unconfirmed, None);
    }
    let _ = refresh::request(workspace, &send.member, send.reader, RefreshKind::Quota).await;
    let verification = workspace.store.lock().ok().and_then(|store| {
        let reader = store.active_account(send.reader.id)?;
        let member = store.active_account(send.member.id)?;
        let scope_id = reader.id.to_string();
        let scope = AccountRouteScope::resolve(&store.routes, &scope_id);
        if !store.automations.wake.is_permit_active(permit)
            || scope.selected_id() != member.id.to_string()
            || member.operating.revision != send.member.revision
            || reader.operating.revision != send.reader.revision
            || reader.operating.quota.error.is_some()
        {
            return None;
        }
        let window = reader
            .operating
            .quota
            .primary
            .as_ref()
            .filter(|window| window.observed_at_ms >= finished_at);
        Some(verify_wake_countdown(Some(&send.baseline), window))
    });
    completion(
        if verification.is_some_and(|value| value != WakeVerificationOutcome::Unconfirmed) {
            WakeCompletionOutcome::Confirmed
        } else {
            WakeCompletionOutcome::Unconfirmed
        },
        None,
    )
}
