use super::{
    Account, AccountAction, OAuthClientKind, Store, StoredCodexCredentials, TOKEN_REFRESH_SKEW_MS,
    Target, Workspace, account_for_target, account_member_key, busy, changed, connected_grant,
    find, health, http, linked_quota_reader, not_ready, now_ms, refresh_failed, selected_account,
    storage_error, supports_native_quota,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};
use uuid::Uuid;
use zenith_relay_core::{
    GatewayRuntime,
    accounts::{
        AccountHealthState, AccountQuotaOutcome, AccountRouteScope, PreparedToken,
        TokenAuthorityError, TokenDispatchRevision, TokenPreparationFailure,
        apply_model_discovery_failure, automatic_quota_monitoring_eligible,
        linked_quota::{read_in_order, reader_priority, uses_linked_quota},
        recover_model_discovery_state, reduce_account_quota,
    },
    error_codes,
    providers::chatgpt::{
        AccountModelsClient, CodexQuotaClient, ModelDiscoveryFailure, ModelDiscoveryFailureCode,
        configured_codex_client_version,
    },
    quota::{QuotaErrorState, QuotaRefreshFailure, QuotaRefreshResult, subscription_plan_changed},
    scheduler::refresh::{
        RECENT_ACTIVITY_WINDOW_MS, RefreshIdentity, RefreshJob, RefreshKind, RefreshOutcome,
        quota_verification_delay,
        service::{RefreshRegistration, RefreshResult, RefreshService, RefreshWaitError},
    },
};

mod subscription;
#[cfg(test)]
pub(super) use subscription::SubscriptionReader;

pub(super) type Service = RefreshService<Result<bool, ReadError>>;

#[derive(Clone, Copy)]
pub(super) enum ReadError {
    Changed,
    NotReady,
    Busy,
    Storage,
    Provider,
}

impl From<ReadError> for http::Rejection {
    fn from(value: ReadError) -> Self {
        match value {
            ReadError::Changed => changed(),
            ReadError::NotReady => not_ready(),
            ReadError::Busy => busy(),
            ReadError::Storage => storage_error(),
            ReadError::Provider => refresh_failed(),
        }
        .into()
    }
}

// Hosted has opaque revision IDs rather than Desktop's monotonic revisions.
// Retire a queue key on revision changes; the store still fences the write.
pub(super) fn identity(revision: Uuid) -> RefreshIdentity {
    RefreshIdentity::new(revision.to_string(), 0, 0)
}

fn uses_kind(
    store: &Store,
    account: &Account,
    kind: RefreshKind,
    credential: &StoredCodexCredentials,
) -> bool {
    let action = match kind {
        // A linked card can verify an existing session without exchanging a grant.
        RefreshKind::Auth if uses_linked_quota(account.method) => AccountAction::Prepare,
        RefreshKind::Auth => AccountAction::Renew,
        RefreshKind::Quota => AccountAction::ReadQuota,
        RefreshKind::Models => AccountAction::ReadModels,
        _ => return false,
    };
    account.allows_grant(store.auth, credential, action)
}

fn automatic(account: &Account, kind: RefreshKind) -> bool {
    automatic_quota_monitoring_eligible(account.operating.enabled, account.operating.auth)
        && match kind {
            RefreshKind::Auth | RefreshKind::Quota => true,
            RefreshKind::Models => account.operating.in_pool,
            _ => false,
        }
}

// Auth has no polling interval. Arm it from the persisted grant, not from a
// linked quota reader or the lifetime of the previous access token.
pub(super) fn renewal_delay(grant: &StoredCodexCredentials, now: u64) -> Option<u64> {
    grant.refresh_token()?;
    let due = grant.expires_at_ms()?.saturating_sub(TOKEN_REFRESH_SKEW_MS);
    let earliest = grant
        .siwc_registration()
        .and_then(|r| r.earliest_refresh_at_ms)
        .unwrap_or(0);
    Some(due.max(earliest).saturating_sub(now))
}

fn activity(workspace: &Workspace, now: u64) -> BTreeSet<String> {
    workspace
        .pool
        .runtime()
        .active_member_keys(now, RECENT_ACTIVITY_WINDOW_MS)
}

fn group_active(store: &Store, id: Uuid, active: &BTreeSet<String>) -> bool {
    store
        .route_ids(id)
        .filter_map(|id| store.active_account(id))
        .any(|row| active.contains(&account_member_key(&row.id.to_string())))
}

// A runtime can outlive a rebind. Never resolve its callbacks against a newer
// inventory: the scheduler retires these exact identities on replacement.
pub(super) struct RuntimeRefresh {
    revisions: HashMap<String, RefreshIdentity>,
    service: std::sync::Weak<Service>,
}

impl RuntimeRefresh {
    pub(super) fn new(bindings: &BTreeMap<Uuid, (Uuid, Uuid)>, refresh: &Arc<Service>) -> Self {
        Self {
            revisions: bindings
                .values()
                .map(|(binding, revision)| (binding.to_string(), identity(*revision)))
                .collect(),
            service: Arc::downgrade(refresh),
        }
    }

    pub(super) fn track(self, runtime: &GatewayRuntime) {
        let catalog = Arc::new(self);
        let quota = catalog.clone();
        runtime.set_siwc_quota_callback(move |binding, _| {
            if let Some(scope) = quota.revisions.get(binding)
                && let Some(service) = quota.service.upgrade()
            {
                service.check_linked_quota(&scope.member_id);
            }
        });
        let activity = catalog.clone();
        runtime.set_activity_callback(move |event| {
            if (event.in_flight != 0 || event.active_request_count != 0)
                && let Some(scope) = activity.revisions.get(&event.candidate_id)
                && let Some(refresh) = activity.service.upgrade()
            {
                refresh.set_member_active(&scope.member_id);
            }
        });
        runtime
            .set_codex_catalog_hint_callback(move |id, delay| catalog.catalog_changed(&id, delay));
    }

    pub(super) fn catalog_changed(&self, binding: &str, delay_ms: u64) -> bool {
        let Some(scope) = self.revisions.get(binding) else {
            return false;
        };
        self.service
            .upgrade()
            .is_some_and(|service| service.schedule_after(scope, RefreshKind::Models, delay_ms))
    }
}

pub(in crate::auth::local_accounts) fn reconcile(workspace: &Arc<Workspace>, store: &Store) {
    let service = &workspace.pool.refresh;
    let now = now_ms();
    let active = activity(workspace, now);
    let revisions: HashMap<_, _> = store
        .accounts
        .iter()
        .filter(|row| row.trash.is_none())
        .map(|row| (row.id.to_string(), row.operating.revision.to_string()))
        .collect();
    service.set_activity_groups(store.routes.iter().map(|group| {
        group
            .account_ids
            .iter()
            .filter_map(|id| revisions.get(id).cloned())
            .collect()
    }));
    let mut keep = BTreeSet::new();
    for row in store
        .accounts
        .iter()
        .filter(|row| store.auth.account(row.method) && row.trash.is_none())
    {
        let Some(grant) = connected_grant(row, now) else {
            continue;
        };
        let active = group_active(store, row.id, &active);
        for kind in [RefreshKind::Auth, RefreshKind::Quota, RefreshKind::Models] {
            if kind == RefreshKind::Auth && !store.is_selected(row.id) {
                continue;
            }
            if uses_kind(store, row, kind, &grant) && register(workspace, row, kind, active).is_ok()
            {
                let key = identity(row.operating.revision);
                if kind == RefreshKind::Auth
                    && let Some(delay) = renewal_delay(&grant, now)
                {
                    service.schedule_after(&key, kind, delay);
                }
                keep.insert((key, kind));
            }
        }
    }
    service.retain(|identity, kind| keep.contains(&(identity.clone(), kind)));
}

fn register(
    workspace: &Arc<Workspace>,
    row: &Account,
    kind: RefreshKind,
    active: bool,
) -> Result<(), RefreshWaitError> {
    let target = Target::from(row);
    let weak = Arc::downgrade(workspace);
    workspace.pool.refresh.register(
        RefreshRegistration {
            identity: identity(target.revision),
            kind,
            origin: "https://chatgpt.com".into(),
            active,
            automatic: automatic(row, kind),
            // Only new or re-enabled registrations are brought forward. A cached
            // model list remains usable while the first observation is in flight.
            due_now: kind != RefreshKind::Auth,
        },
        move |job| {
            let weak = weak.clone();
            Box::pin(async move {
                let Some(workspace) = weak.upgrade() else {
                    return RefreshResult {
                        refresh_value: Err(ReadError::Changed),
                        outcome: RefreshOutcome::Unsupported,
                    };
                };
                let refresh_value = read(&workspace, &target, &job).await;
                let outcome = match refresh_value {
                    Ok(_) => RefreshOutcome::Success,
                    Err(ReadError::NotReady) => RefreshOutcome::Unsupported,
                    _ => RefreshOutcome::retry_after(workspace.pool.refresh.now_ms(), None),
                };
                RefreshResult {
                    refresh_value,
                    outcome,
                }
            })
        },
    )
}

pub(super) async fn card(workspace: &Arc<Workspace>, target: Target) -> http::ResponseResult<()> {
    let (kind, readers, selected_read) = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let row = selected_account(&store, &target)?;
        if !store.auth.account(row.method) {
            return Err(not_ready().into());
        }
        let now = now_ms();
        let mut readers = Vec::new();
        if uses_linked_quota(row.method) && row.state(now) != "sign_in_required" {
            readers.extend(store.route_ids(target.id).filter_map(|id| {
                let reader = store.active_account(id)?;
                if !store.auth.account(reader.method) {
                    return None;
                }
                let expiry = linked_quota_reader(reader, now)?;
                Some((
                    Target::from(reader),
                    reader_priority(reader.method, &reader.operating.quota, expiry, now),
                ))
            }));
            readers.sort_by_key(|(_, priority)| Reverse(*priority));
        }
        let kind = if !readers.is_empty() || supports_native_quota(row.method) {
            RefreshKind::Quota
        } else {
            RefreshKind::Models
        };
        let selected_read =
            if kind == RefreshKind::Quota && row.operating.in_pool && super::can_admit(row, now) {
                Some(RefreshKind::Models)
            } else if !readers.is_empty() && row.state(now) == "connected" {
                Some(RefreshKind::Auth)
            } else {
                None
            };
        (kind, readers, selected_read)
    };
    let mut readers = readers.into_iter().map(|(reader, _)| reader);
    let first = readers.next().unwrap_or(target);
    let refresh = read_in_order(
        first,
        readers,
        |reader| request(workspace, &target, reader, kind),
        // Good quota counters do not mean the reader could confirm a subscription date.
        |usable| *usable && subscription::card_has_current_date(workspace, &target),
    );
    if let Some(selected) = selected_read {
        let (account, quota) = tokio::join!(request(workspace, &target, target, selected), refresh);
        account?;
        quota?;
    } else {
        refresh.await?;
    }
    Ok(())
}

pub(super) async fn request(
    workspace: &Arc<Workspace>,
    card: &Target,
    target: Target,
    kind: RefreshKind,
) -> http::ResponseResult<bool> {
    let waiter_error = |error| match error {
        RefreshWaitError::Stale => ReadError::Changed,
        RefreshWaitError::Full => ReadError::Busy,
        _ => ReadError::Storage,
    };
    {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let owner = selected_account(&store, card)?;
        if card.id != target.id
            && !owner
                .stored_credential()
                .is_some_and(|grant| owner.allows_grant(store.auth, &grant, AccountAction::Prepare))
        {
            return Err(not_ready().into());
        }
        let row = account_for_target(&store.accounts, &target)?;
        let now = now_ms();
        let grant = connected_grant(row, now).ok_or_else(not_ready)?;
        if !uses_kind(&store, row, kind, &grant) {
            return Err(not_ready().into());
        }
        register(
            workspace,
            row,
            kind,
            group_active(&store, row.id, &activity(workspace, now)),
        )
        .map_err(waiter_error)?;
    }
    let result = workspace
        .pool
        .refresh
        .request(&identity(target.revision), kind)
        .await
        .map_err(waiter_error)?;
    (*result).map_err(Into::into)
}

pub(in crate::auth::local_accounts) enum Probe {
    Models(Result<Vec<String>, ModelDiscoveryFailure>),
    Quota(Result<Box<QuotaRefreshResult>, QuotaRefreshFailure>),
}

impl Probe {
    pub(in crate::auth::local_accounts) fn quota(
        result: Result<QuotaRefreshResult, QuotaRefreshFailure>,
    ) -> Self {
        Self::Quota(result.map(Box::new))
    }

    fn rejected(&self) -> bool {
        match self {
            Self::Models(Err(err)) => err.code == ModelDiscoveryFailureCode::Unauthorized,
            Self::Quota(Err(err)) => err.http_status() == Some(401),
            _ => false,
        }
    }

    fn retry_after_ms(&self) -> Option<u64> {
        match self {
            Self::Models(Err(err)) => err.retry_after_ms,
            Self::Quota(Err(err)) => err.retry_after_ms(),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(super) type ProbeReader =
    Box<dyn Fn(&Account, &StoredCodexCredentials, &str, RefreshKind) -> Probe + Send + Sync>;

fn current<'a>(
    store: &'a Store,
    target: &Target,
    job: &RefreshJob,
) -> Result<&'a Account, ReadError> {
    let row = account_for_target(&store.accounts, target).map_err(|_| ReadError::Changed)?;
    if !store.auth.account(row.method)
        || (!job.manual && !automatic(row, job.kind))
        || (job.kind == RefreshKind::Auth && !store.is_selected(row.id))
    {
        return Err(ReadError::Changed);
    }
    Ok(row)
}

// A credential replacement can leave the card revision unchanged. A pending
// probe must neither send with, invalidate, nor publish for the replacement.
fn current_prepared<'a>(
    store: &'a Store,
    target: &Target,
    job: &RefreshJob,
    prepared: &PreparedToken,
) -> Result<(&'a Account, StoredCodexCredentials), ReadError> {
    let row = current(store, target, job)?;
    let _version = prepared
        .dispatch_revision()
        .guard()
        .ok_or(ReadError::Changed)?;
    let credential = row.stored_credential().ok_or(ReadError::NotReady)?;
    if !uses_kind(store, row, job.kind, &credential)
        || !credential
            .to_token_set()
            .is_ok_and(|tokens| tokens == prepared.tokens)
    {
        return Err(ReadError::Changed);
    }
    Ok((row, credential))
}

async fn probe(
    workspace: &Workspace,
    target: &Target,
    job: &RefreshJob,
    prepared: &PreparedToken,
) -> Result<Probe, ReadError> {
    let _route = workspace.pool.auth.host.lock_account(target.id).await;
    let (account, credential) = {
        let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
        let (row, credential) = current_prepared(&store, target, job, prepared)?;
        (row.clone(), credential)
    };
    let token = prepared.tokens.access_token();
    #[cfg(test)]
    if let Some(read) = &workspace.pool.probe_reader {
        return Ok(read(&account, &credential, token, job.kind));
    }
    let proxy = account.proxy().map_err(|_| ReadError::Provider)?;
    let id = credential
        .provider_account_id()
        .ok_or(ReadError::NotReady)?;
    Ok(match job.kind {
        RefreshKind::Models => {
            Probe::Models(match AccountModelsClient::new_with_proxy(proxy.as_ref()) {
                Ok(client) => {
                    client
                        .with_account_device_identity(device_identity(workspace, &account)?)
                        .with_oauth_client_kind(account.method)
                        .discover(token, id, &configured_codex_client_version())
                        .await
                }
                Err(err) => Err(err),
            })
        }
        RefreshKind::Quota => {
            Probe::quota(match CodexQuotaClient::new_with_proxy(proxy.as_ref()) {
                Ok(client) => {
                    client
                        .with_account_device_identity(device_identity(workspace, &account)?)
                        .refresh_data_with_subscription(
                            token,
                            id,
                            now_ms(),
                            &account.operating.subscription,
                            false,
                        )
                        .await
                }
                Err(err) => Err(err),
            })
        }
        _ => return Err(ReadError::NotReady),
    })
}

fn device_identity(
    workspace: &Workspace,
    account: &Account,
) -> Result<zenith_relay_core::providers::chatgpt::AccountDeviceIdentity, ReadError> {
    let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
    let id = account.id.to_string();
    Ok(
        zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
            AccountRouteScope::resolve(&store.routes, &id).device_profile_id(),
        ),
    )
}

async fn read(workspace: &Workspace, target: &Target, job: &RefreshJob) -> Result<bool, ReadError> {
    let auth = &workspace.pool.auth;
    let grant = {
        let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
        let row = current(&store, target, job)?;
        let credential = connected_grant(row, now_ms()).ok_or(ReadError::NotReady)?;
        if !uses_kind(&store, row, job.kind, &credential) {
            return Err(ReadError::NotReady);
        }
        auth.register(row, &credential)
            .map_err(|_| ReadError::Storage)?;
        credential
    };
    let id = grant.local_account_id();
    let skew = if grant.refresh_token().is_some() {
        TOKEN_REFRESH_SKEW_MS
    } else {
        0
    };
    let prepare = || {
        auth.authority.prepare_and_persist_with_revision(
            id,
            now_ms(),
            skew,
            auth.refresh.as_ref(),
            auth.persist.as_ref(),
        )
    };
    let mut prepared = match prepare().await {
        Ok(prepared) => prepared,
        Err(failure) => return preparation_failed(workspace, target, job, failure).await,
    };
    if job.kind == RefreshKind::Auth {
        let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
        let (_, saved) = current_prepared(&store, target, job, &prepared)?;
        if let Some(delay) = renewal_delay(&saved, now_ms()) {
            // A short-lived or deferred token must not create a hot loop.
            workspace
                .pool
                .refresh
                .schedule_after(&job.identity, job.kind, delay.max(30_000));
        }
        return Ok(true);
    }
    let mut result = probe(workspace, target, job, &prepared).await?;
    if result.rejected() {
        {
            let store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
            current_prepared(&store, target, job, &prepared)?;
        }
        if auth
            .authority
            .invalidate_access_revision_and_persist(
                id,
                prepared.dispatch_revision(),
                now_ms(),
                auth.persist.as_ref(),
            )
            .await
            .map_err(|_| ReadError::Provider)?
        {
            prepared = match prepare().await {
                Ok(prepared) => prepared,
                Err(failure) => return preparation_failed(workspace, target, job, failure).await,
            };
            result = probe(workspace, target, job, &prepared).await?;
        }
    }
    if let Some(delay) = result.retry_after_ms() {
        workspace
            .pool
            .refresh
            .respect_retry_after(&job.identity, job.kind, delay);
    }
    let (result, subscription) = match result {
        Probe::Quota(quota) => {
            let _guard = auth.host.lock_account(target.id).await;
            let (quota, subscription) =
                subscription::read(workspace, target, job, &prepared, quota.map(|q| *q)).await?;
            (Probe::quota(quota), Some(subscription))
        }
        models => (models, None),
    };
    let _locks = workspace.pool.lock_observation(target.id).await;
    let mut store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
    apply(
        workspace,
        &mut store,
        target,
        job,
        result,
        subscription,
        &prepared,
    )
}

fn apply(
    workspace: &Workspace,
    store: &mut Store,
    target: &Target,
    job: &RefreshJob,
    probe: Probe,
    subscription: Option<subscription::Observation>,
    prepared: &PreparedToken,
) -> Result<bool, ReadError> {
    let (previous, _) = current_prepared(store, target, job, prepared)?;
    let mut next = store.accounts.clone();
    let row = find(&mut next, target).map_err(|_| ReadError::Changed)?;
    let op = &mut row.operating;
    let now = now_ms();
    let mut subscription_checked = false;
    let mut transitions = Vec::new();
    let success = match probe {
        Probe::Models(Ok(models)) => {
            op.models = Some(zenith_relay_core::normalize_model_ids(models));
            recover_model_discovery_state(&mut op.auth, &mut op.health, &mut op.last_error);
            if op.health == AccountHealthState::Unknown {
                op.health = AccountHealthState::Healthy;
            }
            true
        }
        Probe::Models(Err(error)) => {
            apply_model_discovery_failure(
                &mut op.auth,
                &mut op.health,
                &mut op.last_error,
                error.code.management_code(),
                error.retryable,
            );
            false
        }
        Probe::Quota(quota) => {
            let reduce = |result| {
                reduce_account_quota(
                    &op.quota,
                    &op.subscription,
                    op.health,
                    op.last_error.as_deref(),
                    result,
                    now,
                )
            };
            let update = reduce(quota.map(|q| *q))
                .or_else(|_| {
                    reduce(Err(QuotaRefreshFailure::new(
                        error_codes::QUOTA_INVALID_RESPONSE,
                        false,
                    )))
                })
                .map_err(|_| ReadError::Provider)?;
            op.quota = update.quota;
            op.subscription = update.subscription;
            if let Some(observation) = subscription {
                subscription_checked = observation.checked;
                op.subscription = observation.snapshot;
            }
            op.health = update.health;
            op.last_error = update.last_error_code;
            if let Some(plan) = &op.subscription.plan_type {
                row.plan = Some(plan.clone());
            }
            if let AccountQuotaOutcome::Updated {
                transitions: edges, ..
            } = update.outcome
            {
                transitions = edges;
                true
            } else {
                false
            }
        }
    };
    let usable =
        op.quota.error.is_none() && op.quota.has_reported_base_quota() && health(row).is_eligible();
    let delay = (success && job.kind == RefreshKind::Quota)
        .then(|| quota_verification_delay(&target.id.to_string(), &row.operating.quota, now))
        .flatten();
    let plan_changed = job.kind == RefreshKind::Quota
        && subscription_plan_changed(previous.plan.as_deref(), row.plan.as_deref());
    commit(
        workspace,
        store,
        next,
        target.id,
        prepared.dispatch_revision(),
    )?;
    let service = &workspace.pool.refresh;
    if subscription_checked {
        subscription::record_success(workspace, job);
    }
    service.set_active(
        &job.identity,
        group_active(store, target.id, &activity(workspace, now)),
    );
    if let Some(delay) = delay {
        service.schedule_after(&job.identity, job.kind, delay);
    }
    if plan_changed {
        service.mark_dirty(&job.identity, RefreshKind::Models);
    }
    if success && job.kind == RefreshKind::Quota {
        if let Some(row) = store.active_account(target.id) {
            service.quota_observed(job, &row.operating.quota);
        }
        super::automations::observed(workspace, store, *target, &transitions);
    }
    if success {
        Ok(usable)
    } else {
        Err(ReadError::Provider)
    }
}

async fn preparation_failed(
    workspace: &Workspace,
    target: &Target,
    job: &RefreshJob,
    failure: TokenPreparationFailure,
) -> Result<bool, ReadError> {
    let _locks = workspace.pool.lock_observation(target.id).await;
    let revision = failure.revision.as_ref().ok_or(ReadError::Changed)?;
    let mut store = workspace.store.lock().map_err(|_| ReadError::Storage)?;
    let row = current(&store, target, job)?;
    let saved = row.stored_credential().ok_or(ReadError::Changed)?;
    if !uses_kind(&store, row, job.kind, &saved) {
        return Err(ReadError::Changed);
    }
    if let TokenAuthorityError::RefreshDeferred { retry_at_ms } = failure.error {
        workspace.pool.refresh.respect_retry_after(
            &job.identity,
            job.kind,
            retry_at_ms.saturating_sub(now_ms()),
        );
        return Err(ReadError::Provider);
    }
    if job.kind == RefreshKind::Auth {
        selected_account(&store, target).map_err(|_| ReadError::Changed)?;
        let _revision = revision.guard().ok_or(ReadError::Changed)?;
        return Err(match failure.error {
            TokenAuthorityError::RequiresReauth(_) | TokenAuthorityError::AccessTokenExpired => {
                ReadError::NotReady
            }
            TokenAuthorityError::AccountNotFound => ReadError::Changed,
            _ => ReadError::Provider,
        });
    }
    let mut next = store.accounts.clone();
    let row = find(&mut next, target).map_err(|_| ReadError::Changed)?;
    // TokenAuthority alone decides if the grant needs fresh sign-in.
    if job.kind == RefreshKind::Quota {
        row.operating.quota.error = Some(QuotaErrorState::new(
            error_codes::QUOTA_TOKEN_REFRESH,
            now_ms(),
        ));
    } else {
        let op = &mut row.operating;
        apply_model_discovery_failure(
            &mut op.auth,
            &mut op.health,
            &mut op.last_error,
            error_codes::MODELS_PREPARE,
            true,
        );
    }
    commit(workspace, &mut store, next, target.id, revision)?;
    Err(ReadError::Provider)
}

fn commit(
    workspace: &Workspace,
    store: &mut Store,
    next: Vec<Account>,
    id: Uuid,
    revision: &TokenDispatchRevision,
) -> Result<(), ReadError> {
    workspace
        .pool
        .commit_observation(store, next, id, revision)
        .map_err(|error| {
            if error.status() == axum::http::StatusCode::CONFLICT {
                ReadError::Busy
            } else {
                ReadError::Storage
            }
        })
}
