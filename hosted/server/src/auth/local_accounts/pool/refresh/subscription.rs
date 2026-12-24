use super::{
    AccountAction, OAuthClientKind, PreparedToken, ReadError, RefreshJob, Target, Workspace,
    current_prepared, linked_quota_reader, now_ms, selected_account, subscription_plan_changed,
};
use crate::auth::local_accounts::{pool::can_display_linked_quota, store::Account};
use std::{cmp::Reverse, time::Duration};
use zenith_relay_core::{
    ProxyConfig, error_codes,
    providers::chatgpt::{
        CodexSubscriptionClient, CodexSubscriptionRead, QuotaRefreshOutcome,
        connector::{monitoring::QuotaSubscriptionRead, observations::SubscriptionObservation},
    },
    quota::{QuotaRefreshFailure, QuotaRefreshResult, Subscription},
};

const READ_TIMEOUT: Duration = Duration::from_secs(20);

type Metadata = Result<CodexSubscriptionRead, QuotaRefreshFailure>;
type Quota = Result<QuotaRefreshResult, QuotaRefreshFailure>;

#[cfg(test)]
pub(in crate::auth::local_accounts::pool) type SubscriptionReader =
    Box<dyn Fn(OAuthClientKind, &str, &str, u64) -> Metadata + Send + Sync>;

pub(super) struct Observation {
    pub snapshot: Subscription,
    pub checked: bool,
}

pub(super) fn card_has_current_date(workspace: &Workspace, target: &Target) -> bool {
    let Ok(store) = workspace.store.lock() else {
        return false;
    };
    let Ok(selected) = selected_account(&store, target) else {
        return false;
    };
    let now = now_ms();
    let has_date = |row: &Account| {
        row.operating
            .subscription
            .active_until_ms
            .is_some_and(|until| until > now)
    };
    let own_plan = selected.observed_plan();
    if own_plan.is_some() && has_date(selected) {
        return true;
    }
    let readers = || {
        store
            .route_ids(target.id)
            .filter_map(|id| store.active_account(id))
            .filter(|row| linked_quota_reader(row, now).is_some() && can_display_linked_quota(row))
    };
    let plan = own_plan.or_else(|| {
        readers()
            .enumerate()
            .filter_map(|(index, row)| {
                Some((
                    (
                        row.operating.subscription.updated_at_ms.unwrap_or_default(),
                        Reverse(index),
                    ),
                    row.observed_plan()?,
                ))
            })
            .max_by_key(|(order, _)| *order)
            .map(|(_, plan)| plan)
    });
    plan.is_some_and(|plan| {
        readers().any(|row| {
            has_date(row)
                && row.observed_plan().is_some_and(|reader_plan| {
                    !subscription_plan_changed(Some(plan), Some(reader_plan))
                })
        })
    })
}

pub(super) async fn read(
    workspace: &Workspace,
    target: &Target,
    job: &RefreshJob,
    prepared: &PreparedToken,
    quota: Quota,
) -> Result<(Quota, Observation), ReadError> {
    let rejected = quota
        .as_ref()
        .err()
        .is_some_and(|failure| failure.http_status() == Some(401));
    let (mut read, route) = {
        let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
        let (row, credential) = current_prepared(&store, target, job, prepared)?;
        let previous = row.operating.subscription.clone();
        let read = QuotaSubscriptionRead::new(
            row.method,
            previous.clone(),
            match quota {
                Ok(quota) => QuotaRefreshOutcome::Updated(Box::new(quota)),
                Err(failure) => QuotaRefreshOutcome::Failed {
                    failure,
                    subscription: previous,
                },
            },
        );
        let route = if !rejected
            && (job.manual || read.is_due(now_ms()))
            && zenith_relay_core::poison::mutex(&workspace.pool.subscription_refresh)
                .can_refresh(&job.identity, workspace.pool.refresh.now_ms())
        {
            if !row.allows_grant(store.auth, &credential, AccountAction::ReadSubscription) {
                return Err(ReadError::Changed);
            }
            let id = credential
                .provider_account_id()
                .ok_or(ReadError::NotReady)?
                .to_owned();
            Some((row.method, id, row.proxy()))
        } else {
            None
        };
        (read, route)
    };
    let mut checked = false;
    if let Some((method, id, proxy)) = route {
        let observed_at = now_ms();
        if let Some(result) = fetch(
            workspace,
            method,
            proxy,
            prepared.tokens.access_token(),
            &id,
            observed_at,
        )
        .await
        {
            let _revision = prepared
                .dispatch_revision()
                .guard()
                .ok_or(ReadError::Changed)?;
            let failure = match result {
                Ok(metadata) => read.apply(metadata, observed_at),
                Err(failure) => Some(failure),
            };
            if let Some(failure) = failure {
                zenith_relay_core::poison::mutex(&workspace.pool.subscription_refresh)
                    .record_failure(&job.identity, workspace.pool.refresh.now_ms(), &failure);
            } else {
                checked = true;
            }
        }
    }
    let (quota, observation) = read.finish();
    let snapshot = match observation {
        SubscriptionObservation::Partial(snapshot)
        | SubscriptionObservation::Timestamped(snapshot) => snapshot,
    };
    let quota = match quota {
        QuotaRefreshOutcome::Updated(quota) => Ok(*quota),
        QuotaRefreshOutcome::Failed { failure, .. } => Err(failure),
    };
    Ok((quota, Observation { snapshot, checked }))
}

async fn fetch(
    _workspace: &Workspace,
    _method: OAuthClientKind,
    proxy: Result<Option<ProxyConfig>, &'static str>,
    token: &str,
    id: &str,
    observed_at: u64,
) -> Option<Metadata> {
    #[cfg(test)]
    {
        if let Some(read) = &_workspace.pool.subscription_reader {
            return Some(read(_method, token, id, observed_at));
        }
        if _workspace.pool.probe_reader.is_some() {
            return None;
        }
    }
    let result = tokio::time::timeout(READ_TIMEOUT, async {
        let proxy = proxy.map_err(|_| {
            QuotaRefreshFailure::new(error_codes::SUBSCRIPTION_CONFIGURATION, false)
        })?;
        CodexSubscriptionClient::new_with_proxy_and_timeout(proxy.as_ref(), READ_TIMEOUT)?
            .read(token, id, observed_at)
            .await
    })
    .await;
    Some(result.unwrap_or_else(|_| {
        Err(QuotaRefreshFailure::new(
            error_codes::SUBSCRIPTION_TRANSPORT,
            true,
        ))
    }))
}

pub(super) fn record_success(workspace: &Workspace, job: &RefreshJob) {
    zenith_relay_core::poison::mutex(&workspace.pool.subscription_refresh)
        .record_success(&job.identity, workspace.pool.refresh.now_ms());
}
