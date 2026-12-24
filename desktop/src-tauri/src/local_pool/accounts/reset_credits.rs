use super::{
    quota_refresh::{AccountQuotaOutcome, AccountQuotaRefreshResponse, verify_reset_account_quota},
    refresh_observations::AccountRefreshScope,
};
use crate::local_pool::{
    error::{CommandError, LocalPoolError, Result as LocalResult},
    refresh,
    runtime::current_time_ms,
    state::DesktopState,
    store::{AccountRefreshFence, LocalPoolStore},
};
use serde::Serialize;
use tauri::State;

#[cfg(test)]
use zenith_relay_core::providers::chatgpt::connector::reset_credits::ResetCreditsSnapshot;
use zenith_relay_core::providers::chatgpt::connector::reset_credits::{
    ResetHttpResponse,
    workflow::{self, ResetHost},
};
use zenith_relay_core::{accounts::AccountRouteScope, automations::reset_resources};

mod trace;
pub(crate) use trace::{ResetAttempt, ResetDispatch, ResetOrigin, ResetPostEvidence};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsumeResetCreditResponse {
    pub refreshed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_error: Option<String>,
}

#[tauri::command]
pub async fn consume_local_reset_credit(
    account_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<ConsumeResetCreditResponse> {
    consume_local_reset_credit_for_account(&state, &account_id)
        .await
        .map_err(Into::into)
}

pub(crate) async fn consume_local_reset_credit_for_account(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<ConsumeResetCreditResponse> {
    let _reset = state.reset_redemption_guard().await;
    let scope = AccountRefreshScope::capture(state, account_id).await?;
    let attempt = ResetAttempt::new(ResetOrigin::Manual(&scope.initial_account.account.quota));
    consume_reset_credit_for_scope(state, &scope.fence, &attempt).await?;

    let verification = verify_reset_account_quota(state, &scope.fence).await;
    attempt.record_verification(account_id, verification.as_ref().ok());
    Ok(reset_verification_result(verification))
}

fn reset_verification_result(
    verification: LocalResult<AccountQuotaRefreshResponse>,
) -> ConsumeResetCreditResponse {
    let refresh_error = match verification.map(|response| response.quota) {
        Ok(AccountQuotaOutcome::Updated { .. }) => None,
        Ok(AccountQuotaOutcome::Failed { code, .. }) => Some(code),
        Ok(AccountQuotaOutcome::Skipped) => Some("Quota verification was skipped.".into()),
        Err(error) => Some(error.message),
    };
    ConsumeResetCreditResponse {
        refreshed: refresh_error.is_none(),
        refresh_error,
    }
}

async fn consume_reset_credit_for_scope(
    state: &DesktopState,
    fence: &AccountRefreshFence,
    attempt: &ResetAttempt<'_>,
) -> LocalResult<()> {
    consume_reset_credit_when(state, fence, attempt, |_| async {
        let store = state.store()?;
        Ok(Some(ResetDispatch {
            fingerprint: manual_reset_fingerprint(&store, &fence.account_id, current_time_ms()),
            ..ResetDispatch::default()
        }))
    })
    .await
    .map(|_| ())
}

fn manual_reset_fingerprint(
    store: &LocalPoolStore,
    account_id: &str,
    now_ms: u64,
) -> Option<String> {
    let markers = &store.automations().weekly_reset_fingerprints;
    // Manual spending must not replace a live automatic fence or claim an existing one.
    if reset_resources::already_attempted(
        AccountRouteScope::Standalone(account_id),
        markers,
        now_ms,
    ) {
        return None;
    }
    let quota = &store.account(account_id)?.account.quota;
    let fingerprint = quota
        .secondary
        .as_ref()
        .filter(|window| window.is_exhausted())
        .or(quota.primary.as_ref())
        .filter(|window| window.is_exhausted())?
        .exhaustion_transition_fingerprint
        .as_ref()?;
    (markers.get(account_id) != Some(fingerprint)).then(|| fingerprint.clone())
}

pub(crate) async fn consume_reset_credit_when<F, Fut>(
    state: &DesktopState,
    fence: &AccountRefreshFence,
    attempt: &ResetAttempt<'_>,
    plan: F,
) -> LocalResult<bool>
where
    F: Fn(Option<u64>) -> Fut + Sync,
    Fut: std::future::Future<Output = LocalResult<Option<ResetDispatch>>> + Send,
{
    let lock = state.quota_account_lock(&fence.account_id)?;
    let _guard = lock.lock().await;
    workflow::redeem(
        &DesktopResetHost {
            state,
            fence,
            attempt,
            plan,
        },
        &attempt.request_id,
    )
    .await
}

struct DesktopResetHost<'a, F> {
    state: &'a DesktopState,
    fence: &'a AccountRefreshFence,
    attempt: &'a ResetAttempt<'a>,
    plan: F,
}

impl<F, Fut> ResetHost for DesktopResetHost<'_, F>
where
    F: Fn(Option<u64>) -> Fut + Sync,
    Fut: std::future::Future<Output = LocalResult<Option<ResetDispatch>>> + Send,
{
    type Authorization = super::quota_refresh::PreparedAccountAuthorization;
    type Error = LocalPoolError;

    fn validate(&self) -> LocalResult<()> {
        self.state
            .store()?
            .ensure_account_refresh_current(self.fence)
    }

    fn error(
        error: zenith_relay_core::providers::chatgpt::connector::reset_credits::ResetCreditsError,
    ) -> Self::Error {
        http::local_error(error)
    }

    async fn prepare(&self) -> LocalResult<Self::Authorization> {
        refresh::request_authorization_now(self.state, self.fence).await
    }

    async fn recover(&self, rejected: &Self::Authorization) -> LocalResult<Self::Authorization> {
        http::retry_authorization(self.state, &self.fence.account_id, rejected).await
    }

    async fn balance(&self, authorization: &Self::Authorization) -> LocalResult<ResetHttpResponse> {
        http::get_reset_credits(self.state, &self.fence.account_id, authorization).await
    }

    fn clear_rejected(&self) -> LocalResult<()> {
        if let Some(fingerprint) = self.attempt.dispatch_fingerprint() {
            self.state
                .clear_weekly_reset_attempt(self.fence, &fingerprint)?;
        }
        Ok(())
    }

    async fn dispatch(
        &self,
        authorization: &Self::Authorization,
        request_id: &str,
        expiry_ms: Option<u64>,
    ) -> LocalResult<Option<ResetHttpResponse>> {
        let Some(dispatch) =
            record_reset_dispatch(self.state, self.fence, || (self.plan)(expiry_ms)).await?
        else {
            return Ok(None);
        };
        self.validate()?;
        self.attempt
            .record_dispatch(&self.fence.account_id, dispatch);
        let result = http::post_reset_credit(
            self.state,
            &self.fence.account_id,
            authorization,
            request_id,
        )
        .await;
        self.attempt.record_post_result(
            &self.fence.account_id,
            result.as_ref().ok().map(|response| response.status),
        );
        result.map(Some)
    }
}

async fn record_reset_dispatch<F, Fut>(
    state: &DesktopState,
    fence: &AccountRefreshFence,
    plan: F,
) -> LocalResult<Option<ResetDispatch>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = LocalResult<Option<ResetDispatch>>>,
{
    let _mutation = state.setup_guard().await;
    state.store()?.ensure_account_refresh_current(fence)?;
    // Recheck the member, rule and quota after waiting for settings mutations,
    // in the same critical section as the durable redemption marker.
    let Some(dispatch) = plan().await? else {
        return Ok(None);
    };
    if let Some(fingerprint) = &dispatch.fingerprint {
        state.mark_weekly_reset_applied(&fence.account_id, fingerprint)?;
    }
    Ok(Some(dispatch))
}

#[cfg(test)]
fn available_reset_expiry(snapshot: &ResetCreditsSnapshot) -> LocalResult<Option<u64>> {
    workflow::available_expiry(snapshot).map_err(http::local_error)
}

type CommandResult<T> = std::result::Result<T, CommandError>;

mod http;
#[cfg(test)]
use zenith_relay_core::providers::chatgpt::connector::reset_credits::snapshot;

#[cfg(test)]
use http::reset_http_error;
#[cfg(test)]
use snapshot::{is_codex_credit, parse_snapshot};

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    #[test]
    fn manual_reset_does_not_report_failed_or_skipped_verification_as_refreshed() {
        let response = |quota| {
            reset_verification_result(Ok(AccountQuotaRefreshResponse {
                account: crate::local_pool::refresh::tests::account(),
                quota,
            }))
        };
        let failed = response(AccountQuotaOutcome::Failed {
            code: "synthetic_quota_failure".into(),
            retryable: true,
        });
        assert!(!failed.refreshed);
        assert_eq!(
            failed.refresh_error.as_deref(),
            Some("synthetic_quota_failure")
        );
        let skipped = response(AccountQuotaOutcome::Skipped);
        assert!(!skipped.refreshed);
        assert!(skipped.refresh_error.is_some());
        let updated = response(AccountQuotaOutcome::Updated {
            transitions: Vec::new(),
            exhaustion_transitions: Vec::new(),
        });
        assert!(updated.refreshed);
        assert!(updated.refresh_error.is_none());
    }

    fn marked_dispatch(fingerprint: &str) -> ResetDispatch {
        ResetDispatch {
            fingerprint: Some(fingerprint.into()),
            ..ResetDispatch::default()
        }
    }

    #[tokio::test]
    async fn policy_is_rechecked_after_waiting_for_settings_before_recording_dispatch() {
        use crate::local_pool::refresh::tests::{account, cleanup, state};
        use std::sync::atomic::{AtomicBool, Ordering};
        let state = state();
        let account = account();
        let id = account.account.id.clone();
        state.store().unwrap().upsert_account(account).unwrap();
        let (_, fence) = state.store().unwrap().account_refresh_scope(&id).unwrap();
        let allowed = AtomicBool::new(true);
        {
            let mutation = state.setup_guard().await;
            let attempt = record_reset_dispatch(&state, &fence, || {
                std::future::ready(Ok(allowed
                    .load(Ordering::SeqCst)
                    .then(|| marked_dispatch("synthetic-cycle"))))
            });
            tokio::pin!(attempt);
            assert!(futures_util::poll!(attempt.as_mut()).is_pending());
            allowed.store(false, Ordering::SeqCst);
            drop(mutation);
            assert!(attempt.await.unwrap().is_none());
        }
        assert!(
            !state
                .weekly_reset_was_applied(&id, "synthetic-cycle")
                .unwrap()
        );
        cleanup(state).await;
    }

    #[tokio::test]
    async fn rejection_only_clears_the_marker_written_by_that_dispatch() {
        use crate::local_pool::refresh::tests::{account, cleanup, state};
        let state = state();
        let account = account();
        let id = account.account.id.clone();
        state
            .store()
            .unwrap()
            .upsert_account(account.clone())
            .unwrap();
        let fence = state.store().unwrap().account_refresh_fence(&id).unwrap();
        let attempt = ResetAttempt::new(ResetOrigin::WeeklyReserve(&account.account.quota));
        let host = DesktopResetHost {
            state: &state,
            fence: &fence,
            attempt: &attempt,
            plan: |_| std::future::ready(Ok(None)),
        };
        let dispatch = record_reset_dispatch(&state, &fence, || async {
            Ok(Some(marked_dispatch("synthetic-cycle")))
        })
        .await
        .unwrap()
        .unwrap();
        attempt.record_dispatch(&id, dispatch);
        host.clear_rejected().unwrap();
        assert!(
            !state
                .weekly_reset_was_applied(&id, "synthetic-cycle")
                .unwrap()
        );

        state.mark_weekly_reset_applied(&id, "newer-cycle").unwrap();
        host.clear_rejected().unwrap();
        assert!(state.weekly_reset_was_applied(&id, "newer-cycle").unwrap());
        cleanup(state).await;
    }

    #[tokio::test]
    async fn a_manual_reset_leaves_an_automatic_fence_intact() {
        use crate::local_pool::refresh::tests::{account, cleanup, state};
        use zenith_relay_core::quota::{QuotaWindow, QuotaWindowKind};

        let state = state();
        let now = current_time_ms();
        let deadline = now + 60_000;
        let mut account = account();
        let id = account.account.id.clone();
        account.account.quota.secondary = Some(QuotaWindow {
            kind: QuotaWindowKind::Secondary,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: Some(0),
            explicitly_full: None,
            reset_at_ms: Some(deadline),
            window_minutes: Some(10_080),
            observed_at_ms: now,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: Some("synthetic-cycle".into()),
        });
        state
            .store()
            .unwrap()
            .upsert_account(account.clone())
            .unwrap();
        let fence = state.store().unwrap().account_refresh_fence(&id).unwrap();
        assert_eq!(
            manual_reset_fingerprint(&state.store().unwrap(), &id, now).as_deref(),
            Some("synthetic-cycle")
        );
        let pending = reset_resources::threshold_pending_marker(deadline);
        let confirmed = format!("weekly-threshold:{deadline}");
        for marker in [pending, confirmed, "synthetic-cycle".into()] {
            state.mark_weekly_reset_applied(&id, &marker).unwrap();
            let attempt = ResetAttempt::new(ResetOrigin::Manual(&account.account.quota));
            let plan = |_| async {
                let store = state.store()?;
                Ok(Some(ResetDispatch {
                    fingerprint: manual_reset_fingerprint(&store, &id, now),
                    ..ResetDispatch::default()
                }))
            };
            let dispatch = record_reset_dispatch(&state, &fence, || plan(None))
                .await
                .unwrap()
                .unwrap();
            assert!(dispatch.fingerprint.is_none());
            attempt.record_dispatch(&id, dispatch);
            let host = DesktopResetHost {
                state: &state,
                fence: &fence,
                attempt: &attempt,
                plan,
            };
            host.clear_rejected().unwrap();
            assert!(state.weekly_reset_was_applied(&id, &marker).unwrap());
        }
        cleanup(state).await;
    }

    #[test]
    fn redemption_requires_confirmed_positive_credit_availability() {
        let mut snapshot = ResetCreditsSnapshot::default();
        let unknown = available_reset_expiry(&snapshot).unwrap_err();
        assert!(unknown.message.contains("not confirmed"));
        snapshot.available_count = Some(0);
        let empty = available_reset_expiry(&snapshot).unwrap_err();
        assert!(empty.message.contains("no reset credits"));
        snapshot.available_count = Some(1);
        assert_eq!(available_reset_expiry(&snapshot).unwrap(), None);
        snapshot.next_expires_at = Some(1_800_000_000);
        assert_eq!(
            available_reset_expiry(&snapshot).unwrap(),
            Some(1_800_000_000_000)
        );
    }

    #[test]
    fn parses_camel_case_snapshot_and_expiry() {
        let payload = serde_json::json!({
            "availableCount": "2",
            "credits": [
                {"id": "a", "status": "AVAILABLE", "expiresAt": 1_800_000_000_000i64},
                {"id": "b", "status": "redeemed"}
            ]
        });
        let snapshot = parse_snapshot(&payload);
        assert_eq!(snapshot.available_count, Some(2));
        assert_eq!(snapshot.credits[0].status.as_deref(), Some("available"));
        assert_eq!(snapshot.credits[0].expires_at, Some(1_800_000_000));
        assert_eq!(snapshot.next_expires_at, Some(1_800_000_000));
    }

    #[test]
    fn parses_compatible_credit_containers_without_exposing_upstream_ids() {
        for payload in [
            serde_json::json!({"credits": [{"id": "secret", "expires_at": "2027-07-03T04:05:06Z"}]}),
            serde_json::json!({"rate_limit_reset_credits": [{"expiresAt": "2027-07-04T04:05:06Z"}]}),
            serde_json::json!({"items": [{"expires_at": "2027-07-05T04:05:06Z"}]}),
            serde_json::json!({"data": [{"expires_at": "2027-07-06T04:05:06Z"}]}),
            serde_json::json!([{"expires_at": "2027-07-07T04:05:06Z"}]),
        ] {
            let snapshot = parse_snapshot(&payload);
            assert_eq!(snapshot.available_count, Some(1));
            assert_eq!(snapshot.credits.len(), 1);
            assert!(!serde_json::to_string(&snapshot).unwrap().contains("secret"));
        }
    }

    #[test]
    fn filters_non_codex_and_non_available_credit_entries() {
        let payload = serde_json::json!({
            "credits": [
                {"type": "codex_rate_limits", "status": "available"},
                {"type": "other_feature", "status": "available"},
                {"type": "codex_rate_limits", "status": "redeemed"}
            ]
        });
        let snapshot = parse_snapshot(&payload);
        assert_eq!(snapshot.available_count, Some(1));
        assert_eq!(snapshot.credits.len(), 2);
        assert!(snapshot.credits.iter().all(is_codex_credit));
    }

    #[test]
    fn derives_count_when_upstream_omits_it() {
        let payload = serde_json::json!({
            "credits": [
                {"status": "available"},
                {"status": "expired"},
                {"status": "used"}
            ]
        });
        assert_eq!(parse_snapshot(&payload).available_count, Some(1));
    }

    #[test]
    fn status_error_does_not_include_response_body() {
        let error = reset_http_error(StatusCode::FORBIDDEN);
        assert!(!error.message.contains("token"));
        assert_eq!(
            error
                .diagnostic
                .as_deref()
                .and_then(|diagnostic| diagnostic.status),
            Some(403)
        );
    }
}
