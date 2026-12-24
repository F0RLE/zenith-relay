use super::{DesktopState, ExcelReader, RefreshRead, RefreshReadResult};
use crate::local_pool::{
    accounts::{
        quota_refresh::{
            AccountQuotaOutcome, PreparedAccountAuthorization,
            prepare_account_request_authorization, read_account_models_once,
            read_account_quota_once,
        },
        refresh_observations::AccountRefreshScope,
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
    runtime::current_time_ms,
    store::AccountRefreshFence,
};
use std::{collections::BTreeSet, sync::atomic::Ordering};
use zenith_relay_core::accounts::AccountRecord;
use zenith_relay_core::providers::connectors::AccountAction;
use zenith_relay_core::scheduler::{
    account_member_key,
    refresh::{
        RefreshJob, RefreshKind, RefreshOutcome,
        service::{RefreshRegistration, RefreshResult, RefreshWaitError},
    },
};

pub(super) async fn reconcile(state: &DesktopState) -> Result<()> {
    let _mutation = state.setup_guard().await;
    let activity = super::active_members(state).await;
    let store = state.store()?;
    state
        .refresh
        .set_activity_groups(store.gateway().account_routes.iter().map(|group| {
            group
                .account_ids
                .iter()
                .map(|id| account_member_key(id))
                .collect()
        }));
    let mut active_fence_ids = BTreeSet::new();
    for account in store
        .accounts()
        .iter()
        .filter(|account| account.recovery.is_none() && account.sign_in_enabled())
    {
        let fence = store.account_refresh_fence(&account.account.id)?;
        active_fence_ids.insert(fence.identity());
        let reader = ExcelReader::resolve(&store, account);
        for kind in [RefreshKind::Auth, RefreshKind::Quota, RefreshKind::Models] {
            register(state, account, fence.clone(), kind, true, &activity, reader)?;
        }
    }
    super::sources::reconcile(state, &store, &activity, &mut active_fence_ids)?;
    state.refresh.retain(|identity, _| {
        active_fence_ids.contains(identity) || super::proxies::is_proxy(identity)
    });
    Ok(())
}

pub(crate) async fn request(
    state: &DesktopState,
    account_id: &str,
    kind: RefreshKind,
) -> RefreshReadResult {
    let fence = {
        let _mutation = state.setup_guard().await;
        let activity = super::active_members(state).await;
        let store = state.store()?;
        let (account, fence) = store.account_refresh_scope(account_id)?;
        if account.recovery.is_some() {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "account requires local recovery before use",
            ));
        }
        // Linked owners without a direct quota reader can still return
        // Skipped. The reader checks ReadQuota before preparing its token.
        let action = if kind == RefreshKind::Models {
            AccountAction::ReadModels
        } else {
            AccountAction::Prepare
        };
        state.check_cached_account(account, action)?;
        let reader = ExcelReader::resolve(&store, account);
        if kind != RefreshKind::Auth {
            register(
                state,
                account,
                fence.clone(),
                RefreshKind::Auth,
                false,
                &activity,
                reader,
            )?;
        }
        register(
            state,
            account,
            fence.clone(),
            kind,
            false,
            &activity,
            reader,
        )?;
        fence
    };
    state
        .refresh
        .request(&fence.identity(), kind)
        .await
        .map_err(super::wait_error)?
        .as_ref()
        .clone()
}

fn register(
    state: &DesktopState,
    account: &LocalAccountRecord,
    fence: AccountRefreshFence,
    kind: RefreshKind,
    due_now: bool,
    activity: &BTreeSet<String>,
    reader: Option<ExcelReader>,
) -> Result<()> {
    let registration = RefreshRegistration {
        identity: fence.identity(),
        kind,
        origin: "https://chatgpt.com".into(),
        active: super::recently_used(account.account.last_used_at_ms)
            || activity.contains(&account_member_key(&account.account.id)),
        automatic: kind != RefreshKind::Auth
            && reader.is_none_or(|reader| reader.automatic(kind))
            && state.refresh_started.load(Ordering::Acquire)
            && state.background_session_active()
            && account.can_monitor_quota(),
        due_now,
    };
    let schedule = reader
        .filter(|_| kind == RefreshKind::Quota)
        .map(|reader| reader.schedule(account, current_time_ms()));
    state.register_refresh_job(registration, schedule, move |state, job| async move {
        let refresh_read = if job.kind == RefreshKind::Auth {
            prepare_authorization(&state, &fence)
                .await
                .map(|prepared| RefreshRead::Authorization(Box::new(prepared)))
        } else {
            execute(&state, &fence, &job).await
        };
        let outcome = match &refresh_read {
            Ok(RefreshRead::Authorization(_)) => RefreshOutcome::Success,
            Ok(RefreshRead::Quota(response))
                if !matches!(response.quota, AccountQuotaOutcome::Failed { .. }) =>
            {
                RefreshOutcome::Success
            }
            Ok(RefreshRead::Models { succeeded: true }) => RefreshOutcome::Success,
            _ if job.kind == RefreshKind::Auth => RefreshOutcome::NoProgress,
            _ => RefreshOutcome::retry_after(state.refresh.now_ms(), None),
        };
        if let Err(error) = &refresh_read {
            crate::diagnostics::record_error(
                "account-refresh",
                Some("refresh_failed"),
                &error.message,
                &[
                    (
                        "account",
                        crate::diagnostics::hash_identifier(&fence.account_id),
                    ),
                    ("job", format!("{:?}", job.kind).to_ascii_lowercase()),
                    ("manual", job.manual.to_string()),
                ],
            );
        }
        RefreshResult {
            refresh_value: refresh_read,
            outcome,
        }
    })
}

pub(super) async fn prepare_authorization(
    state: &DesktopState,
    fence: &AccountRefreshFence,
) -> Result<PreparedAccountAuthorization> {
    let scope = AccountRefreshScope::capture(state, &fence.account_id).await?;
    if scope.fence != *fence
        || scope.initial_account.recovery.is_some()
        || !scope.initial_account.sign_in_enabled()
    {
        return Err(super::wait_error(RefreshWaitError::Stale));
    }
    let prepared = prepare_account_request_authorization(state, &fence.account_id).await?;
    scope.validate(state)?;
    Ok(prepared)
}

pub(in crate::local_pool) async fn request_authorization(
    state: &DesktopState,
    fence: &AccountRefreshFence,
) -> Result<PreparedAccountAuthorization> {
    let authorization_result = state
        .refresh
        .request(&fence.identity(), RefreshKind::Auth)
        .await
        .map_err(super::wait_error)?;
    match authorization_result.as_ref() {
        Ok(RefreshRead::Authorization(prepared)) => Ok((**prepared).clone()),
        Ok(_) => Err(LocalPoolError::invalid_state(
            "unexpected authorization result",
        )),
        Err(error) => Err(error.clone()),
    }
}

/// A reset-credit command may run without an account refresh job. Register
/// only its Auth prerequisite, and retain the caller's original ownership fence.
pub(in crate::local_pool) async fn request_authorization_now(
    state: &DesktopState,
    fence: &AccountRefreshFence,
) -> Result<PreparedAccountAuthorization> {
    state.store()?.ensure_account_refresh_current(fence)?;
    let prepared = match request(state, &fence.account_id, RefreshKind::Auth).await? {
        RefreshRead::Authorization(prepared) => *prepared,
        _ => {
            return Err(LocalPoolError::invalid_state(
                "unexpected authorization result",
            ));
        }
    };
    state.store()?.ensure_account_refresh_current(fence)?;
    Ok(prepared)
}

pub(super) async fn execute(
    state: &DesktopState,
    fence: &AccountRefreshFence,
    job: &RefreshJob,
) -> RefreshReadResult {
    let scope = AccountRefreshScope::capture(state, &fence.account_id).await?;
    let reader = {
        let store = state.store()?;
        ExcelReader::resolve(&store, &scope.initial_account)
    };
    if scope.fence != *fence
        || !scope.initial_account.sign_in_enabled()
        || scope.initial_account.recovery.is_some()
        || (!job.manual
            && (!scope.initial_account.can_monitor_quota()
                || !state.background_session_active()
                || reader.is_some_and(|reader| !reader.automatic(job.kind))))
    {
        return Err(super::wait_error(RefreshWaitError::Stale));
    }
    state.refresh.set_active(
        &job.identity,
        super::recently_used(scope.initial_account.account.last_used_at_ms)
            || super::active_members(state)
                .await
                .contains(&account_member_key(&fence.account_id)),
    );
    let refresh_read = match job.kind {
        RefreshKind::Quota => {
            let mut quota_response = read_account_quota_once(state, &scope, job.manual).await?;
            {
                let _mutation = state.setup_guard().await;
                scope.validate(state)?;
                super::automations::evaluate_updated_transitions(state, &quota_response)?;
            }
            // Reset verification stays inside this job. Enqueuing the same key
            // here would wait on itself, and followers must not settle twice.
            if let Some(verified_response) =
                super::automations::evaluate_weekly_exhaustions(state, &quota_response, fence)
                    .await?
            {
                quota_response = verified_response;
            }
            super::automations::schedule_weekly_reserve_checks(state, &quota_response)?;
            RefreshRead::Quota(Box::new(quota_response))
        }
        RefreshKind::Models => RefreshRead::Models {
            succeeded: read_account_models_once(state, &scope).await?,
        },
        _ => {
            return Err(LocalPoolError::invalid_state(
                "unsupported account refresh kind",
            ));
        }
    };
    let activity = super::active_members(state).await;
    let store = state.store()?;
    store.ensure_account_refresh_current(fence)?;
    if let Some(account) = store.account(&fence.account_id) {
        state.refresh.set_active(
            &job.identity,
            super::recently_used(account.account.last_used_at_ms)
                || activity.contains(&account_member_key(&fence.account_id)),
        );
        if let RefreshRead::Quota(response) = &refresh_read
            && matches!(response.quota, AccountQuotaOutcome::Updated { .. })
        {
            let now = current_time_ms();
            if let Some(reader) = ExcelReader::resolve(&store, account) {
                state
                    .refresh
                    .reader_observed(job, reader.schedule(account, now));
            } else {
                state.refresh.quota_observed(job, &account.account.quota);
                if let Some(delay) = reset_due_delay(&account.account, &response.quota, now) {
                    state
                        .refresh
                        .schedule_after(&job.identity, RefreshKind::Quota, delay);
                }
            }
        }
    }
    Ok(refresh_read)
}

pub(in crate::local_pool) fn reset_due_delay(
    account: &AccountRecord,
    quota: &AccountQuotaOutcome,
    now_ms: u64,
) -> Option<u64> {
    if !matches!(quota, AccountQuotaOutcome::Updated { .. }) {
        return None;
    }
    zenith_relay_core::scheduler::refresh::quota_verification_delay(
        &account.id,
        &account.quota,
        now_ms,
    )
}
