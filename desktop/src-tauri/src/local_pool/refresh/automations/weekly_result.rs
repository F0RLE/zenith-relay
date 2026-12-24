use super::*;
use crate::local_pool::accounts::reset_credits::{
    ResetDispatch, ResetOrigin, ResetPostEvidence, consume_reset_credit_when,
};
use std::future::Future;
use zenith_relay_core::automations::{
    WakeHistory, WakeOutcome, WakeTask,
    reset_resources::{
        fresh_weekly_observation, rule_matches, threshold_window, weekly_reset_window_is_full,
    },
};

pub(super) struct WeeklyResetRun<'a> {
    pub(super) state: &'a DesktopState,
    pub(super) response: &'a AccountQuotaRefreshResponse,
    pub(super) fence: &'a AccountRefreshFence,
    pub(super) member_fence: &'a AccountRefreshFence,
    pub(super) mode: WeeklyResetMode,
}

pub(super) fn matching_rules<'a>(
    tasks: &'a [WakeTask],
    reader: &LocalAccountRecord,
    selected: &LocalAccountRecord,
    mode: WeeklyResetMode,
    now_ms: u64,
) -> impl Iterator<Item = &'a WakeTask> {
    tasks.iter().filter(move |task| match mode {
        WeeklyResetMode::Reserve => {
            task.weekly_reset_remaining_basis_points.is_none()
                && rule_matches(task, reader, selected)
        }
        WeeklyResetMode::Threshold => {
            threshold_window(reader, selected, std::slice::from_ref(*task), true, now_ms).is_some()
        }
    })
}

pub(super) fn verified_recovery(
    response: &AccountQuotaRefreshResponse,
    now_ms: u64,
) -> Option<&QuotaWindow> {
    if !matches!(response.quota, AccountQuotaOutcome::Updated { .. }) {
        return None;
    }
    fresh_weekly_observation(&response.account.account.quota, now_ms)
        .filter(|window| weekly_reset_window_is_full(window))
}

impl WeeklyResetRun<'_> {
    fn dispatch_plan(&self, fingerprint: &str, now_ms: u64) -> Result<Option<ResetDispatch>> {
        let store = self.state.store()?;
        store.ensure_account_refresh_current(self.fence)?;
        store.ensure_account_refresh_current(self.member_fence)?;
        let (Some(reader), Some(selected)) = (
            store.account(&self.fence.account_id),
            store.account(&self.member_fence.account_id),
        ) else {
            return Ok(None);
        };
        let rule_ids: Vec<_> = matching_rules(
            &store.automations().tasks,
            reader,
            selected,
            self.mode,
            now_ms,
        )
        .map(|task| task.id.clone())
        .collect();
        Ok((!rule_ids.is_empty()).then(|| ResetDispatch {
            fingerprint: Some(fingerprint.to_owned()),
            rule_ids,
        }))
    }

    pub(super) async fn redeem<F, Fut>(
        &self,
        fingerprint: &str,
        should_consume: F,
    ) -> Result<Option<AccountQuotaRefreshResponse>>
    where
        F: Fn(Option<u64>) -> Fut + Sync,
        Fut: Future<Output = Result<bool>> + Send,
    {
        let quota = &self.response.account.account.quota;
        let attempt = ResetAttempt::new(match self.mode {
            WeeklyResetMode::Reserve => ResetOrigin::WeeklyReserve(quota),
            WeeklyResetMode::Threshold => ResetOrigin::WeeklyThreshold(quota),
        });
        let started_at_ms = current_time_ms();
        let _ = consume_reset_credit_when(self.state, self.fence, &attempt, |expiry| {
            let eligible = should_consume(expiry);
            async move {
                if !eligible.await? {
                    return Ok(None);
                }
                self.dispatch_plan(fingerprint, current_time_ms())
            }
        })
        .await;
        let evidence = attempt.post_evidence();
        // Lost replies still merit one quota read, never another POST.
        let verification = if evidence == ResetPostEvidence::NeedsVerification {
            verify_automatic_weekly_reset(self.state, self.fence, &attempt).await
        } else {
            Ok(None)
        };
        let completed_at_ms = current_time_ms();
        let verified = verification
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .and_then(|response| verified_recovery(response, completed_at_ms))
            .is_some_and(|window| {
                recovery_precedes_natural_reset(quota, window, started_at_ms, completed_at_ms)
            });
        if let Some(outcome) = evidence.weekly_outcome(verified)
            && self
                .record(
                    &attempt.dispatched_rule_ids(),
                    fingerprint,
                    started_at_ms,
                    completed_at_ms,
                    outcome,
                )
                .is_err()
        {
            crate::diagnostics::record_error(
                "reset-credit",
                Some("weekly_reset_history_write_failed"),
                "Could not save the weekly reset result.",
                &[],
            );
        }
        verification
    }

    fn record(
        &self,
        rule_ids: &[String],
        fingerprint: &str,
        started_at_ms: u64,
        completed_at_ms: u64,
        outcome: WakeOutcome,
    ) -> Result<()> {
        self.state.record_automation_history(|store| {
            if store.ensure_account_refresh_current(self.fence).is_err()
                || store
                    .ensure_account_refresh_current(self.member_fence)
                    .is_err()
            {
                return Vec::new();
            }
            rule_ids
                .iter()
                .filter(|id| store.automations().tasks.iter().any(|task| &task.id == *id))
                .map(|id| WakeHistory {
                    task_id: id.clone(),
                    account_id: self.member_fence.account_id.clone(),
                    window_kind: QuotaWindowKind::Secondary,
                    transition_fingerprint: fingerprint.to_owned(),
                    model_id: None,
                    trigger: WakeTrigger::Weekly,
                    attempt: 1,
                    outcome,
                    started_at_ms,
                    completed_at_ms,
                    latency_ms: Some(completed_at_ms.saturating_sub(started_at_ms)),
                    input_tokens: None,
                    output_tokens: None,
                    error_code: None,
                })
                .collect()
        })
    }
}

fn recovery_precedes_natural_reset(
    baseline: &zenith_relay_core::quota::QuotaSnapshot,
    recovered: &QuotaWindow,
    started_at_ms: u64,
    completed_at_ms: u64,
) -> bool {
    baseline
        .secondary
        .as_ref()
        .and_then(|window| window.reset_at_ms)
        .is_some_and(|deadline| {
            recovered.observed_at_ms >= started_at_ms && completed_at_ms < deadline
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::refresh::tests::{cleanup, state};
    use reserve_tests::exhausted_response;

    #[tokio::test]
    async fn a_weekly_attempt_is_saved_for_current_matching_rules_and_survives_restart() {
        let state = state();
        let mut response = exhausted_response(&state);
        let now_ms = current_time_ms();
        let account_id = &response.account.account.id;
        let fence = state
            .store()
            .unwrap()
            .account_refresh_fence(account_id)
            .unwrap();
        response
            .account
            .account
            .quota
            .secondary
            .as_mut()
            .unwrap()
            .available_basis_points = Some(100);
        let mut records = {
            let mut store = state.store().unwrap();
            let mut records = store.automations().clone();
            records.tasks[0].weekly_reset_remaining_basis_points = Some(100);
            for (id, threshold) in [
                ("edited-before-send", 200),
                ("enabled-before-send", 99),
                ("removed-after-send", 100),
            ] {
                let mut rule = records.tasks[0].clone();
                rule.id = id.into();
                rule.weekly_reset_remaining_basis_points = Some(threshold);
                records.tasks.push(rule);
            }
            store.upsert_account(response.account.clone()).unwrap();
            store.replace_automations(records.clone()).unwrap();
            records
        };
        let run = WeeklyResetRun {
            state: &state,
            response: &response,
            fence: &fence,
            member_fence: &fence,
            mode: WeeklyResetMode::Threshold,
        };
        records.tasks[1].weekly_reset_remaining_basis_points = Some(99);
        records.tasks[2].weekly_reset_remaining_basis_points = Some(200);
        state
            .store()
            .unwrap()
            .replace_automations(records.clone())
            .unwrap();
        let dispatch = run
            .dispatch_plan("synthetic-week", now_ms)
            .unwrap()
            .unwrap();
        assert_eq!(
            dispatch.rule_ids,
            [
                "synthetic-weekly",
                "enabled-before-send",
                "removed-after-send"
            ]
        );
        records.tasks[2].weekly_reset_remaining_basis_points = Some(50);
        records.tasks.pop();
        state.store().unwrap().replace_automations(records).unwrap();
        run.record(
            &dispatch.rule_ids,
            "synthetic-week",
            now_ms,
            now_ms + 100,
            WakeOutcome::Unconfirmed,
        )
        .unwrap();
        state
            .store()
            .unwrap()
            .invalidate_account_refresh(&[account_id])
            .unwrap();
        run.record(
            &dispatch.rule_ids,
            "stale",
            now_ms,
            now_ms + 200,
            WakeOutcome::Confirmed,
        )
        .unwrap();

        let root = state.root.clone();
        state.refresh.shutdown().await;
        drop(state);
        let reopened = DesktopState::open(root).unwrap();
        {
            let store = reopened.store().unwrap();
            let history = store.automations().state.history();
            assert_eq!(
                history
                    .iter()
                    .map(|event| event.task_id.as_str())
                    .collect::<Vec<_>>(),
                ["synthetic-weekly", "enabled-before-send"]
            );
            for event in history {
                assert_eq!(event.trigger, WakeTrigger::Weekly);
                assert_eq!(event.window_kind, QuotaWindowKind::Secondary);
                assert_eq!(event.outcome, WakeOutcome::Unconfirmed);
                assert!(event.model_id.is_none());
            }
        }
        cleanup(reopened).await;
    }

    #[tokio::test]
    async fn an_updated_quota_read_does_not_confirm_a_partial_weekly_recovery() {
        let state = state();
        let mut response = exhausted_response(&state);
        let now_ms = current_time_ms();
        let window = response.account.account.quota.secondary.as_mut().unwrap();
        window.available_basis_points = Some(9_999);
        window.explicitly_full = None;
        assert!(verified_recovery(&response, now_ms).is_none());
        response
            .account
            .account
            .quota
            .secondary
            .as_mut()
            .unwrap()
            .available_basis_points = Some(10_000);
        assert!(verified_recovery(&response, now_ms).is_some());
        response.quota = AccountQuotaOutcome::Skipped;
        assert!(verified_recovery(&response, now_ms).is_none());
        cleanup(state).await;
    }

    #[tokio::test]
    async fn full_quota_at_the_natural_deadline_is_not_proof_of_the_attempt() {
        let state = state();
        let response = exhausted_response(&state);
        let quota = &response.account.account.quota;
        let mut window = quota.secondary.clone().unwrap();
        let deadline = window.reset_at_ms.unwrap();
        let started = window.observed_at_ms + 1;
        for (observed, completed, attributed) in [
            (started - 1, started, false),
            (started, started + 1, true),
            (deadline - 2, deadline - 1, true),
            (deadline - 1, deadline, false),
            (deadline, deadline + 1, false),
        ] {
            window.observed_at_ms = observed;
            assert_eq!(
                recovery_precedes_natural_reset(quota, &window, started, completed),
                attributed
            );
        }
        cleanup(state).await;
    }
}
