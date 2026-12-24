use super::super::{
    accounts::{
        pool_resources::linked_credential_facts,
        quota_refresh::{
            AccountQuotaOutcome, AccountQuotaRefreshResponse, refresh_account_quota_once,
        },
        wake::{completion_from_execution, execute_with_runtime, wake_member, wake_quota_reader},
    },
    error::Result,
    runtime::runtime_from_store,
    state::DesktopState,
    store::{AccountRefreshFence, gateway_keys::SYSTEM_GATEWAY_KEY_ID},
};
use super::{WAKE_BATCH_SIZE, WORKER_ERROR_RETRY_MS};
use std::{collections::HashMap, time::Duration};
use tauri::{AppHandle, Manager};
use zenith_relay_core::{
    automations::{
        WakeCompletion, WakeCompletionOutcome, WakePermit, WakeTrigger, WakeVerificationOutcome,
        fresh_full_primary, verify_wake_countdown,
    },
    quota::QuotaWindow,
    unix_time_ms as current_time_ms,
};

pub(super) async fn wake_loop(app: AppHandle) {
    loop {
        let state = app.state::<DesktopState>();
        state.wait_for_background_session_active().await;
        let wait_result = tokio::select! {
            _ = state.wait_for_background_session_inactive() => continue,
            wake_wait_result = wait_for_automatic_wake(&state) => wake_wait_result,
        };
        if let Err(error) = wait_result {
            crate::diagnostics::record_error(
                "background-wake",
                Some("schedule_failed"),
                &error.message,
                &[],
            );
            tokio::time::sleep(Duration::from_millis(WORKER_ERROR_RETRY_MS)).await;
            continue;
        }
        if !state.background_session_active() {
            continue;
        }
        let permits = match app
            .state::<DesktopState>()
            .claim_due_automatic_wakes(current_time_ms(), WAKE_BATCH_SIZE)
        {
            Ok(permits) => permits,
            Err(error) => {
                crate::diagnostics::record_error(
                    "background-wake",
                    Some("claim_failed"),
                    &error.message,
                    &[],
                );
                tokio::time::sleep(Duration::from_millis(WORKER_ERROR_RETRY_MS)).await;
                continue;
            }
        };
        let state = app.state::<DesktopState>();
        let wake_run_result = run_wake_permits(&state, permits).await;
        if let Err(error) = wake_run_result {
            crate::diagnostics::record_error(
                "background-wake",
                Some("execution_failed"),
                &error.message,
                &[],
            );
            tokio::time::sleep(Duration::from_millis(WORKER_ERROR_RETRY_MS)).await;
        }
    }
}

async fn wait_for_automatic_wake(state: &DesktopState) -> Result<()> {
    match due_wait(state.next_automatic_wake_due()?, current_time_ms()) {
        DueWait::Ready => {}
        DueWait::Notify => state.wait_for_wake().await,
        DueWait::Sleep(delay) => {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                _ = state.wait_for_wake() => {},
            }
        }
    }
    Ok(())
}

async fn run_wake_permits(state: &DesktopState, permits: Vec<WakePermit>) -> Result<()> {
    let mut first_error = None;
    for permit in permits {
        let account_hash = crate::diagnostics::hash_identifier(&permit.account_id);
        match execute_wake_permit(state, &permit).await {
            Ok(Some(completion)) => {
                if let Err(error) = state.complete_wake(permit, completion) {
                    crate::diagnostics::record_error(
                        "background-wake",
                        Some("complete_failed"),
                        &error.message,
                        &[("account", account_hash.clone())],
                    );
                    first_error.get_or_insert(error);
                }
            }
            Ok(None) => {}
            Err(error) => {
                crate::diagnostics::record_error(
                    "background-wake",
                    Some("permit_failed"),
                    &error.message,
                    &[("account", account_hash)],
                );
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(super) async fn execute_wake_permit(
    state: &DesktopState,
    permit: &WakePermit,
) -> Result<Option<WakeCompletion>> {
    if !state.is_wake_permit_active(permit)? {
        return Ok(None);
    }
    let account_hash = crate::diagnostics::hash_identifier(&permit.account_id);
    let (execution, dispatch) = {
        let live = state.gateway.runtime().await;
        // Keep the setup guard through execution only when building a
        // temporary runtime; the listener already owns the live scheduler.
        let mutation = if live.is_none() {
            Some(state.setup_guard().await)
        } else {
            None
        };
        let Some(dispatch) = wake_dispatch(state, permit)? else {
            return Ok(Some(skipped_completion()));
        };
        let runtime = match live {
            Some(runtime) => Ok(runtime),
            None => match state.gateway.runtime().await {
                Some(runtime) => Ok(runtime),
                None => runtime_from_store(state).await,
            },
        };
        let runtime = match runtime {
            Ok(runtime) => runtime,
            Err(error) => {
                crate::diagnostics::record_error(
                    "background-wake",
                    Some("runtime_create_failed"),
                    &error.message,
                    &[("account", account_hash.clone())],
                );
                return Ok(Some(WakeCompletion {
                    outcome: WakeCompletionOutcome::Failed,
                    completed_at_ms: current_time_ms(),
                    latency_ms: None,
                    input_tokens: None,
                    output_tokens: None,
                    error_code: Some(
                        zenith_relay_core::error_codes::WAKE_INVALID_CONFIGURATION.to_string(),
                    ),
                }));
            }
        };
        // Runtime assembly can yield. Read the current baseline just before use.
        let dispatch = if mutation.is_some() {
            let Some(current) = wake_dispatch(state, permit)? else {
                return Ok(Some(skipped_completion()));
            };
            current
        } else {
            dispatch
        };
        (
            execute_with_runtime(runtime, SYSTEM_GATEWAY_KEY_ID, &permit.request).await,
            dispatch,
        )
    };
    if !state.is_wake_permit_active(permit)? {
        return Ok(None);
    }
    let verification = if execution.is_ok() {
        let after_execution_ms = current_time_ms();
        tokio::time::sleep(Duration::from_millis(permit.verification_delay_ms)).await;
        if !state.is_wake_permit_active(permit)? {
            return Ok(None);
        }
        if dispatch.is_current(state)? {
            match refresh_account_quota_once(state, &dispatch.reader.account_id).await {
                Ok(response) if dispatch.is_current(state)? => verification_from_refresh(
                    &dispatch.reader.account_id,
                    &dispatch.baseline,
                    after_execution_ms,
                    &response,
                ),
                Ok(_) => WakeVerificationOutcome::Unconfirmed,
                Err(error) => {
                    crate::diagnostics::record_error(
                        "background-wake",
                        Some("verification_refresh_failed"),
                        &error.message,
                        &[("account", account_hash)],
                    );
                    WakeVerificationOutcome::Unconfirmed
                }
            }
        } else {
            WakeVerificationOutcome::Unconfirmed
        }
    } else {
        WakeVerificationOutcome::Unconfirmed
    };
    Ok(Some(completion_from_execution(
        &execution,
        verification,
        current_time_ms(),
    )))
}

struct WakeDispatch {
    member: AccountRefreshFence,
    reader: AccountRefreshFence,
    baseline: QuotaWindow,
}

impl WakeDispatch {
    fn is_current(&self, state: &DesktopState) -> Result<bool> {
        let store = state.store()?;
        let gateway = store.gateway();
        Ok(store.ensure_account_refresh_current(&self.member).is_ok()
            && store.ensure_account_refresh_current(&self.reader).is_ok()
            && gateway.account_route_is_selected(&self.member.account_id)
            && (self.member == self.reader
                || gateway
                    .account_route_group(&self.reader.account_id)
                    .is_some_and(|group| group.selected_account_id == self.member.account_id)))
    }
}

fn wake_dispatch(state: &DesktopState, permit: &WakePermit) -> Result<Option<WakeDispatch>> {
    if !state.background_session_active() || permit.request.account_id != permit.account_id {
        return Ok(None);
    }
    let store = state.store()?;
    if !state.is_wake_permit_active(permit)? {
        return Ok(None);
    }
    let Some(member) = wake_member(&store, &permit.account_id)
        .filter(|member| member.account.id == permit.account_id)
    else {
        return Ok(None);
    };
    if !store.automations().tasks.iter().any(|task| {
        task.id == permit.task_id
            && task.enabled
            && task.trigger == WakeTrigger::QuotaFull
            && task.account_selector.matches(&member.account)
    }) {
        return Ok(None);
    }
    let credentials = if store
        .gateway()
        .account_route_group(&permit.account_id)
        .is_some()
    {
        linked_credential_facts(state, &store, [permit.account_id.as_str()])?
    } else {
        HashMap::new()
    };
    let now_ms = current_time_ms();
    let Some(reader) = wake_quota_reader(&store, member, &credentials, now_ms)
        .filter(|reader| reader.account.id == permit.verification.reader_id(&permit.account_id))
    else {
        return Ok(None);
    };
    let Some(baseline) = fresh_full_primary(&reader.account.quota, now_ms).filter(|window| {
        window.full_transition_fingerprint.as_deref() == Some(&permit.transition_fingerprint)
    }) else {
        return Ok(None);
    };
    if permit.verification.baseline_window.is_none()
        || permit.verification.has_natural_use_since_transition(
            member
                .account
                .last_used_at_ms
                .max(reader.account.last_used_at_ms),
        )
    {
        return Ok(None);
    }
    Ok(Some(WakeDispatch {
        member: store.account_refresh_fence(&member.account.id)?,
        reader: store.account_refresh_fence(&reader.account.id)?,
        baseline: baseline.clone(),
    }))
}

fn skipped_completion() -> WakeCompletion {
    WakeCompletion {
        outcome: WakeCompletionOutcome::Skipped,
        completed_at_ms: current_time_ms(),
        latency_ms: None,
        input_tokens: None,
        output_tokens: None,
        error_code: None,
    }
}

pub(super) fn verification_from_refresh(
    reader_id: &str,
    baseline: &QuotaWindow,
    after_execution_ms: u64,
    response: &AccountQuotaRefreshResponse,
) -> WakeVerificationOutcome {
    let account = &response.account.account;
    if account.id != reader_id
        || account.quota.error.is_some()
        || !matches!(&response.quota, AccountQuotaOutcome::Updated { .. })
    {
        return WakeVerificationOutcome::Unconfirmed;
    }
    verify_wake_countdown(
        Some(baseline),
        account
            .quota
            .window(baseline.kind)
            .filter(|window| window.observed_at_ms >= after_execution_ms),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DueWait {
    Ready,
    Notify,
    Sleep(Duration),
}

fn due_wait(next_due_at_ms: Option<u64>, now_ms: u64) -> DueWait {
    match next_due_at_ms {
        None => DueWait::Notify,
        Some(due_at_ms) if due_at_ms <= now_ms => DueWait::Ready,
        Some(due_at_ms) => DueWait::Sleep(Duration::from_millis(due_at_ms - now_ms)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::full_window;
    use super::*;
    use crate::local_pool::{
        models::AccountRouteGroup,
        refresh::tests::{account, cleanup, state},
    };
    use zenith_relay_core::{
        automations::{
            AccountSelector, WakeDecision, WakeExecutionPolicy, WakeModelPolicy, WakeTask,
        },
        providers::chatgpt::CodexQuotaClient,
        quota::{QuotaTransition, QuotaWindowKind},
        scheduler::QUOTA_STALE_AFTER_MS,
    };

    #[test]
    fn due_wait_uses_deadline_or_notification_without_polling() {
        assert_eq!(due_wait(None, 100), DueWait::Notify);
        assert_eq!(due_wait(Some(100), 100), DueWait::Ready);
        assert_eq!(due_wait(Some(90), 100), DueWait::Ready);
        assert_eq!(
            due_wait(Some(150), 100),
            DueWait::Sleep(Duration::from_millis(50))
        );
    }

    #[tokio::test]
    async fn preflight_skips_stale_quota_and_keeps_the_cycle_eligible_for_a_fresh_read() {
        let state = state();
        state.set_background_session_active(true);
        let now = current_time_ms();
        let mut member = account();
        member.account.in_pool = true;
        let mut baseline = full_window(Some(now), now);
        member.account.quota.primary = Some(baseline.clone());
        let task = WakeTask {
            id: "wake_preflight".into(),
            enabled: true,
            account_selector: AccountSelector::AccountIds([member.account.id.clone()].into()),
            window_kinds: [QuotaWindowKind::Primary].into(),
            model_policy: WakeModelPolicy::Explicit("gpt-test".into()),
            trigger: WakeTrigger::QuotaFull,
            weekly_reset_remaining_basis_points: None,
            fallback_schedule: None,
            execution_policy: WakeExecutionPolicy::Automatic,
            jitter_seconds: 0,
            max_attempts_per_cycle: 1,
            created_at_ms: now,
            updated_at_ms: now,
        };
        {
            let mut store = state.store().unwrap();
            store.upsert_account(member.clone()).unwrap();
            let mut automations = store.automations().clone();
            automations.tasks.push(task.clone());
            store.replace_automations(automations).unwrap();
        }
        let transition = QuotaTransition {
            window_kind: QuotaWindowKind::Primary,
            fingerprint: baseline.full_transition_fingerprint.clone().unwrap(),
            transitioned_at_ms: now,
        };
        let policy = super::super::codex_wake_policy(
            &member,
            &CodexQuotaClient::new().unwrap().capabilities(),
        );
        let claim = |now| {
            let decision = state
                .evaluate_wake_transition(&task, &member.account, &transition, &policy, now)
                .unwrap();
            let WakeDecision::Scheduled(schedule) = decision else {
                panic!("expected scheduled wake, got {decision:?}");
            };
            // Zero selects the default jitter, not immediate execution.
            state
                .claim_due_automatic_wakes(schedule.due_at_ms, 1)
                .unwrap()
                .pop()
                .unwrap()
        };
        let permit = claim(now);
        assert!(wake_dispatch(&state, &permit).unwrap().is_some());

        baseline.observed_at_ms = now - QUOTA_STALE_AFTER_MS - 1;
        baseline.reset_at_ms = Some(baseline.observed_at_ms);
        let mut stale = member.clone();
        stale.account.quota.primary = Some(baseline);
        state.store().unwrap().upsert_account(stale).unwrap();
        let result = execute_wake_permit(&state, &permit).await.unwrap().unwrap();
        assert_eq!(result.outcome, WakeCompletionOutcome::Skipped);
        assert!(state.complete_wake(permit, result).unwrap());

        state
            .store()
            .unwrap()
            .upsert_account(member.clone())
            .unwrap();
        let permit = claim(current_time_ms());
        assert_eq!(permit.attempt, 1);
        assert!(wake_dispatch(&state, &permit).unwrap().is_some());
        cleanup(state).await;
    }

    #[tokio::test]
    async fn verification_cannot_follow_a_detached_quota_reader() {
        let state = state();
        let member = account();
        let reader = account();
        let member_id = member.account.id.clone();
        let reader_id = reader.account.id.clone();
        let dispatch = {
            let mut store = state.store().unwrap();
            store.upsert_account(member).unwrap();
            store.upsert_account(reader).unwrap();
            let mut gateway = store.gateway().clone();
            gateway.account_routes.push(AccountRouteGroup {
                account_ids: vec![member_id.clone(), reader_id.clone()],
                selected_account_id: member_id.clone(),
                notes_account_id: None,
            });
            store.replace_gateway(gateway).unwrap();
            WakeDispatch {
                member: store.account_refresh_fence(&member_id).unwrap(),
                reader: store.account_refresh_fence(&reader_id).unwrap(),
                baseline: full_window(None, current_time_ms()),
            }
        };
        assert!(dispatch.is_current(&state).unwrap());
        {
            let mut store = state.store().unwrap();
            let mut gateway = store.gateway().clone();
            gateway.account_routes.clear();
            store.replace_gateway(gateway).unwrap();
        }
        assert!(!dispatch.is_current(&state).unwrap());
        cleanup(state).await;
    }
}
