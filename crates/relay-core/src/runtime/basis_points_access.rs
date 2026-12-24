//! Fresh BPS access is bound to the executor's proxy and exact credential incarnation.
use super::{
    AccountTransport, AuthenticatedKey, CandidateScope, ExecutorPrepareError, GatewayRuntime,
    PoolScheduler, PreparedAuthorization,
};
use crate::RuntimeCandidate;
use crate::accounts::TokenDispatchRevision;
use crate::providers::chatgpt::{
    BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS, BasisPointsModelAccess, MAX_BASIS_POINTS_ACCESS_BYTES,
    ModelDiscoveryFailure, ModelDiscoveryFailureCode, basis_points_access_url,
    basis_points_headers, parse_basis_points_model_access,
};
use futures_util::{Stream, StreamExt, stream};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const ACCESS_TTL: Duration = Duration::from_secs(60);
const ACCESS_TIMEOUT: Duration = Duration::from_secs(5);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(12);
const DISCOVERY_CONCURRENCY: usize = 4;

#[derive(Clone)]
pub(super) struct CachedBasisPointsAccess {
    result: Result<Arc<BasisPointsModelAccess>, ModelDiscoveryFailure>,
    revision: TokenDispatchRevision,
    expires_at: Instant,
}

#[cfg(test)]
impl CachedBasisPointsAccess {
    pub(super) fn expire(&mut self) {
        self.expires_at = Instant::now();
    }
}

/// Catalog filtering uses a snapshot taken before the scheduler lock. Credential
/// guards precede that lock during dispatch and access publication.
pub(super) struct BasisPointsModelSnapshot {
    // Missing account: not BPS. Missing access: no text models authorized.
    access_by_account: HashMap<String, Option<Arc<BasisPointsModelAccess>>>,
}

impl BasisPointsModelSnapshot {
    pub(super) fn model_available(&self, candidate_id: &str, source_model: &str) -> bool {
        // Office Images is a standalone endpoint, not a Responses model/tool.
        super::is_image_model_id(source_model)
            || self
                .access_by_account
                .get(candidate_id)
                .is_none_or(|access| {
                    access
                        .as_ref()
                        .is_some_and(|access| access.model(source_model.trim()).is_some())
                })
    }
}

enum BasisPointsDiscovery {
    Catalog(Vec<String>),
    Model { id: String, candidates: Vec<String> },
}

impl GatewayRuntime {
    pub(crate) fn is_chatgpt_account(&self, candidate_id: &str) -> bool {
        self.account_state.executors.contains_key(candidate_id)
    }

    pub(crate) fn is_siwc_account(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.transport() == AccountTransport::Siwc)
    }
    pub fn is_basis_points_account(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.transport() == AccountTransport::ExcelBasisPoints)
    }

    pub(super) fn basis_points_model_snapshot(&self) -> BasisPointsModelSnapshot {
        let access_by_account = self
            .account_state
            .executors
            .values()
            .filter(|account| account.transport() == AccountTransport::ExcelBasisPoints)
            .map(|account| {
                let id = &account.id;
                (id.clone(), self.fresh_basis_points_access(id))
            })
            .collect();
        BasisPointsModelSnapshot { access_by_account }
    }

    pub(crate) fn fresh_basis_points_access(
        &self,
        candidate_id: &str,
    ) -> Option<Arc<BasisPointsModelAccess>> {
        self.cached_basis_points_access(candidate_id)?.result.ok()
    }

    fn cached_basis_points_access(&self, candidate_id: &str) -> Option<CachedBasisPointsAccess> {
        let account = self.account_state.executors.get(candidate_id)?;
        // Release the cache lock before acquiring the credential guard.
        // Publication holds the credential guard before editing this cache.
        let mut cached = crate::poison::read(&account.basis_points_access).clone()?;
        let remaining = cached.expires_at.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        drop(cached.revision.guard()?);
        if let Err(error) = &mut cached.result
            && (error.code == ModelDiscoveryFailureCode::RateLimited
                || error.retry_after_ms.is_some())
        {
            // Reusing a failed read must not restart its original Retry-After.
            error.retry_after_ms = Some(remaining.as_millis().min(u128::from(u64::MAX)) as u64);
        }
        Some(cached)
    }

    /// A failed access check hides executable permissions, not the reason the
    /// configured route is unavailable. Let execution report that failure even
    /// when automatic route recovery is disabled.
    pub(crate) fn basis_points_access_failed_for_model(
        &self,
        key: &AuthenticatedKey,
        model: &str,
        protocols: &[crate::WireApi],
    ) -> bool {
        let scope = key.scope_snapshot();
        let candidate_ids = self.basis_points_candidate_ids(&self.lock_scheduler(), |candidate| {
            candidate.is_configured(model, protocols, &scope)
        });
        candidate_ids.iter().any(|candidate_id| {
            self.cached_basis_points_access(candidate_id)
                .is_some_and(|cached| cached.result.is_err())
        })
    }

    pub(super) async fn prepare_basis_points_authorization(
        &self,
        candidate_id: &str,
    ) -> Result<PreparedAuthorization, super::AuthorizedRequestError> {
        self.prepare_basis_points_authorization_with(candidate_id, |rejected| {
            self.prepare_basis_points_token(candidate_id, rejected)
        })
        .await
    }

    async fn prepare_basis_points_authorization_with<F>(
        &self,
        candidate_id: &str,
        authorize: impl Fn(Option<PreparedAuthorization>) -> F,
    ) -> Result<PreparedAuthorization, super::AuthorizedRequestError>
    where
        F: Future<Output = Result<PreparedAuthorization, ExecutorPrepareError>> + Send,
    {
        let mut prepared = authorize(None)
            .await
            .map_err(super::AuthorizedRequestError::Prepare)?;
        let mut access = self.read_basis_points_access(candidate_id, &prepared).await;
        if access
            .as_ref()
            .err()
            .is_some_and(|error| error.code == ModelDiscoveryFailureCode::Unauthorized)
        {
            // Discovery is management I/O, so a proven 401 can be repaired
            // without spending a generation or replaying an accepted request.
            prepared = authorize(Some(prepared))
                .await
                .map_err(super::AuthorizedRequestError::Prepare)?;
            access = self.read_basis_points_access(candidate_id, &prepared).await;
        }
        access.map_err(super::AuthorizedRequestError::ModelAccess)?;
        Ok(prepared)
    }

    async fn prepare_basis_points_token(
        &self,
        candidate_id: &str,
        rejected: Option<PreparedAuthorization>,
    ) -> Result<PreparedAuthorization, ExecutorPrepareError> {
        let now = super::runtime_now_ms();
        match rejected {
            Some(rejected) => {
                self.refresh_authorization_after_unauthorized(candidate_id, &rejected, now)
                    .await
            }
            None => self.prepare_authorization(candidate_id, now).await,
        }
    }

    pub(crate) async fn refresh_basis_points_access(self: &Arc<Self>, key: &AuthenticatedKey) {
        let scope = key.scope_snapshot();
        let candidates = self.basis_points_catalog_candidates(&self.lock_scheduler(), &scope);
        self.refresh_basis_points_catalog(candidates).await;
    }

    async fn refresh_basis_points_catalog(self: &Arc<Self>, candidates: Vec<String>) {
        let refreshes = self.basis_points_access_refreshes(candidates);
        let _ = tokio::time::timeout(DISCOVERY_TIMEOUT, refreshes.for_each(|()| async {})).await;
    }

    fn basis_points_access_refreshes(
        self: &Arc<Self>,
        candidates: Vec<String>,
    ) -> impl Stream<Item = ()> + Send + use<> {
        let runtime = self.clone();
        stream::iter(candidates)
            .map(move |id| {
                let runtime = runtime.clone();
                async move { runtime.refresh_missing_basis_points_access(&id).await }
            })
            .buffer_unordered(DISCOVERY_CONCURRENCY)
    }

    async fn refresh_missing_basis_points_access(self: &Arc<Self>, candidate_id: &str) {
        if self.cached_basis_points_access(candidate_id).is_none() {
            let _ = self
                .prepare_basis_points_authorization_with(candidate_id, |rejected| {
                    self.prepare_discovery_token(candidate_id, rejected)
                })
                .await;
        }
    }

    async fn prepare_discovery_token(
        self: &Arc<Self>,
        candidate_id: &str,
        rejected: Option<PreparedAuthorization>,
    ) -> Result<PreparedAuthorization, ExecutorPrepareError> {
        let account = self
            .account_state
            .executors
            .get(candidate_id)
            .ok_or(ExecutorPrepareError::Authentication)?;
        // Wait in the request, not in a detached task. One authorization per
        // account may finish durable rotation after a lookup is cancelled.
        let guard = account
            .basis_points_access_refresh
            .clone()
            .lock_owned()
            .await;
        let runtime = self.clone();
        let candidate_id = candidate_id.to_owned();
        tokio::spawn(async move {
            let _guard = guard;
            runtime
                .prepare_basis_points_token(&candidate_id, rejected)
                .await
        })
        .await
        .map_err(|_| ExecutorPrepareError::Transient)?
    }

    /// Known generation routes need access checks only for their own model.
    /// A catalog miss still discovers new models from the whole key scope.
    pub(crate) async fn refresh_basis_points_access_for_request(
        self: &Arc<Self>,
        key: &AuthenticatedKey,
        requested_model: &str,
        protocols: &[crate::WireApi],
        response_owner: Option<&str>,
    ) {
        if !key.upstream_protocol.allows(crate::WireApi::Responses)
            || !self
                .account_state
                .executors
                .values()
                .any(|account| account.transport() == AccountTransport::ExcelBasisPoints)
        {
            return;
        }
        let (scope, discovery) = self.inspect_configured_model(
            key,
            requested_model,
            protocols,
            |scheduler, scope, model| {
                let discovery = self.basis_points_discovery(scheduler, &scope, model, protocols);
                (scope, discovery)
            },
        );
        let (model, mut pending) = match discovery {
            BasisPointsDiscovery::Catalog(candidates) => {
                self.refresh_basis_points_catalog(candidates).await;
                return;
            }
            BasisPointsDiscovery::Model { id, candidates } => (id, candidates),
        };
        pending.retain(|id| self.cached_basis_points_access(id).is_none());
        if pending.is_empty() {
            return;
        }
        if let Some(index) =
            response_owner.and_then(|owner| pending.iter().position(|id| id == owner))
        {
            pending.swap(0, index);
        }
        let ready = || {
            // Credential guards must precede the scheduler lock. Stale access
            // stays ineligible even while its replacement is being fetched.
            let fresh = self.basis_points_model_snapshot();
            let now = super::runtime_now_ms();
            self.lock_scheduler().candidates().any(|candidate| {
                response_owner.is_none_or(|owner| candidate.id == owner)
                    && candidate.is_eligible(&model, protocols, &scope, now)
                    && fresh.model_available(&candidate.id, &model)
            })
        };
        let guard = self
            .account_state
            .access_prefetch
            .clone()
            .try_lock_owned()
            .ok();
        let mut route_ready = ready();
        if route_ready && guard.is_none() {
            return;
        }
        let mut refreshes = self.basis_points_access_refreshes(pending).boxed();
        let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
        // A cold request needs one freshly authorized route, not the slowest
        // account in the pool. Finish warming peers without delaying dispatch.
        while !route_ready {
            if !matches!(
                tokio::time::timeout_at(deadline, refreshes.next()).await,
                Ok(Some(()))
            ) {
                return;
            }
            route_ready = ready();
        }
        if let Some(guard) = guard {
            tokio::spawn(async move {
                let _guard = guard;
                let _ = tokio::time::timeout_at(deadline, refreshes.for_each(|()| async {})).await;
            });
        }
    }

    fn basis_points_discovery(
        &self,
        scheduler: &PoolScheduler,
        scope: &CandidateScope,
        model: Option<String>,
        protocols: &[crate::WireApi],
    ) -> BasisPointsDiscovery {
        if let Some(model) = model {
            let visible = |candidate: &RuntimeCandidate| {
                candidate.is_catalog_visible(&model, protocols, scope)
            };
            let candidates = self.basis_points_candidate_ids(scheduler, visible);
            // A visible native or API route also makes this a known model.
            if !candidates.is_empty()
                || scheduler.candidates().any(|candidate| {
                    !self.is_basis_points_account(&candidate.id) && visible(candidate)
                })
            {
                return BasisPointsDiscovery::Model {
                    id: model,
                    candidates,
                };
            }
        }
        BasisPointsDiscovery::Catalog(self.basis_points_catalog_candidates(scheduler, scope))
    }

    fn basis_points_catalog_candidates(
        &self,
        scheduler: &PoolScheduler,
        scope: &CandidateScope,
    ) -> Vec<String> {
        self.basis_points_candidate_ids(scheduler, |candidate| {
            candidate.is_discovery_visible(scope)
        })
    }

    fn basis_points_candidate_ids(
        &self,
        scheduler: &PoolScheduler,
        include: impl Fn(&RuntimeCandidate) -> bool,
    ) -> Vec<String> {
        self.account_state
            .executors
            .values()
            .filter(|account| {
                account.transport() == AccountTransport::ExcelBasisPoints
                    && scheduler.candidate(&account.id).is_some_and(&include)
            })
            .map(|account| account.id.clone())
            .collect()
    }

    async fn read_basis_points_access(
        &self,
        candidate_id: &str,
        prepared: &PreparedAuthorization,
    ) -> Result<Arc<BasisPointsModelAccess>, ModelDiscoveryFailure> {
        let account = self
            .account_state
            .executors
            .get(candidate_id)
            .ok_or_else(|| {
                ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidAccountId)
            })?;
        let revision = prepared.token_revision.as_ref().ok_or_else(|| {
            ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidAccessToken)
        })?;
        let _refresh = account.basis_points_access_refresh.lock().await;
        if let Some(cached) = self
            .cached_basis_points_access(candidate_id)
            .filter(|cache| cache.revision == *revision)
        {
            return cached.result;
        }
        let result = self
            .fetch_basis_points_access(candidate_id, prepared)
            .await
            .map(Arc::new);
        let _guard = prepared.dispatch_guard(self, candidate_id).ok_or_else(|| {
            ModelDiscoveryFailure::retryable(ModelDiscoveryFailureCode::Transport)
        })?;
        let cache_ttl = match &result {
            Ok(access) => {
                if !self.update_account_models(candidate_id, &access.model_ids()) {
                    return Err(ModelDiscoveryFailure::retryable(
                        ModelDiscoveryFailureCode::Transport,
                    ));
                }
                ACCESS_TTL
            }
            // Coalesce concurrent failed reads too, respecting Retry-After.
            // A failure never publishes stale permissions or erases inventory.
            Err(error) => Duration::from_millis(
                error
                    .retry_after_ms
                    .unwrap_or(if error.code == ModelDiscoveryFailureCode::RateLimited {
                        BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS
                    } else {
                        1_000
                    })
                    .max(1_000),
            ),
        };
        let expires_at = Instant::now()
            .checked_add(cache_ttl)
            .unwrap_or_else(|| Instant::now() + ACCESS_TTL);
        *crate::poison::write(&account.basis_points_access) = Some(CachedBasisPointsAccess {
            result: result.clone(),
            revision: revision.clone(),
            expires_at,
        });
        if result
            .as_ref()
            .err()
            .is_some_and(|error| error.code == ModelDiscoveryFailureCode::RateLimited)
        {
            // Access throttling blocks this BPS connection's entire endpoint,
            // without changing quota or the separately stored native login.
            self.lock_scheduler().set_cooldown_with_reason(
                candidate_id,
                "*",
                crate::unix_time_ms().saturating_add(cache_ttl.as_millis() as u64),
                crate::scheduler::CooldownReason::RateLimit,
            );
            self.candidate_availability.notify_waiters();
        } else if result.is_ok() {
            self.clear_candidate_capability_blocks(candidate_id);
        }
        result
    }

    /// Update entitlement metadata without replacing the scheduler or active leases.
    pub fn update_account_subscription_plan(
        &self,
        account_id: &str,
        plan_type: Option<&str>,
    ) -> bool {
        let Some(account) = self.account_state.executors.get(account_id) else {
            return false;
        };
        let mut current = crate::poison::write(&account.subscription_plan_type);
        if current.as_deref() == plan_type {
            return true;
        }
        let _fence = self.fence_candidate_dispatch(account_id);
        *current = plan_type.map(str::to_owned);
        drop(current);
        *crate::poison::write(&account.basis_points_access) = None;
        self.refresh_account_image_models(account_id);
        self.candidate_availability.notify_waiters();
        true
    }

    async fn fetch_basis_points_access(
        &self,
        candidate_id: &str,
        prepared: &PreparedAuthorization,
    ) -> Result<BasisPointsModelAccess, ModelDiscoveryFailure> {
        let account = self
            .account_state
            .executors
            .get(candidate_id)
            .ok_or_else(|| {
                ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidAccountId)
            })?;
        let url = basis_points_access_url(&account.basis_points_url).ok_or_else(|| {
            ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidEndpoint)
        })?;
        if prepared.dispatch_guard(self, candidate_id).is_none() {
            return Err(ModelDiscoveryFailure::retryable(
                ModelDiscoveryFailureCode::Transport,
            ));
        }
        let response = account
            .clients
            .http
            .get(url)
            .headers(basis_points_headers(
                &account.chatgpt_account_id,
                account.chatgpt_user_id.as_deref(),
                account.basis_points_headers.as_ref(),
                Some(&account.device_identity),
            ))
            .header(prepared.header_name.clone(), prepared.authorization.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .timeout(ACCESS_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                ModelDiscoveryFailure::retryable(ModelDiscoveryFailureCode::transport(
                    error.is_timeout(),
                ))
            })?;
        let status = response.status();
        if !status.is_success() {
            let header_delay =
                crate::transport::retry_after_ms(response.headers(), std::time::SystemTime::now());
            return Err(ModelDiscoveryFailure::from_http_status(
                status,
                header_delay,
            ));
        }
        let bytes = crate::transport::collect_limited(response, MAX_BASIS_POINTS_ACCESS_BYTES)
            .await
            .map_err(|error| {
                ModelDiscoveryFailure::retryable(ModelDiscoveryFailureCode::from_body_error(&error))
            })?;
        parse_basis_points_model_access(&bytes)
    }

    pub(super) async fn verify_basis_points_request(
        &self,
        candidate_id: &str,
        prepared: &PreparedAuthorization,
        request: &reqwest::Request,
    ) -> Result<(), super::AuthorizedRequestError> {
        if !self.is_basis_points_account(candidate_id) {
            return Ok(());
        }
        // Only the exact standalone Images endpoints bypass Responses catalog
        // access. Credential, account, key, and dispatch ownership remain checked.
        if request.method() == reqwest::Method::POST
            && self
                .account_state
                .executors
                .get(candidate_id)
                .is_some_and(|account| {
                    ["images/generations", "images/edits"].iter().any(|path| {
                        account.basis_points_url.join(path).ok().as_ref() == Some(request.url())
                    })
                })
        {
            return Ok(());
        }
        let access = self
            .read_basis_points_access(candidate_id, prepared)
            .await
            .map_err(super::AuthorizedRequestError::ModelAccess)?;
        let body = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let Some(model) = body
            .as_ref()
            .and_then(|body| body.get("model"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let Some(available) = access.model(model) else {
            return Err(super::AuthorizedRequestError::ModelUnavailable);
        };
        if let Some(effort) = body
            .as_ref()
            .and_then(|body| body.get("reasoning_effort"))
            .and_then(Value::as_str)
            && !available.supports_reasoning_effort(effort)
        {
            return Err(super::AuthorizedRequestError::ReasoningUnavailable);
        }
        Ok(())
    }
}
