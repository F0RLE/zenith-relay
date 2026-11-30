//! Fresh BPS access is bound to the executor's proxy and exact credential incarnation.
use super::{AuthenticatedKey, ExecutorPrepareError, GatewayRuntime, PreparedAuthorization};
use crate::accounts::TokenDispatchRevision;
use crate::providers::chatgpt::{
    BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS, BasisPointsModelAccess, MAX_BASIS_POINTS_ACCESS_BYTES,
    ModelDiscoveryFailure, ModelDiscoveryFailureCode, OAuthClientKind, basis_points_access_url,
    basis_points_headers, parse_basis_points_model_access,
};
use futures_util::{StreamExt, stream};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ACCESS_TTL: Duration = Duration::from_secs(60);
const ACCESS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct CachedBasisPointsAccess {
    result: Result<BasisPointsModelAccess, ModelDiscoveryFailure>,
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
    models_by_account: HashMap<String, HashSet<String>>,
}

impl BasisPointsModelSnapshot {
    pub(super) fn model_available(&self, candidate_id: &str, source_model: &str) -> bool {
        // Office Images is a standalone endpoint, not a Responses model/tool.
        super::is_image_model_id(source_model)
            || self
                .models_by_account
                .get(candidate_id)
                .is_none_or(|models| models.contains(&crate::model_id_key(source_model)))
    }
}

fn failure(code: ModelDiscoveryFailureCode, retryable: bool) -> ModelDiscoveryFailure {
    ModelDiscoveryFailure {
        code,
        retryable,
        http_status: None,
        retry_after_ms: None,
    }
}

impl GatewayRuntime {
    pub(crate) fn is_chatgpt_account(&self, candidate_id: &str) -> bool {
        self.account_state.executors.contains_key(candidate_id)
    }

    pub(crate) fn is_siwc_account(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.oauth_client_kind == OAuthClientKind::Siwc)
    }
    pub fn is_basis_points_account(&self, candidate_id: &str) -> bool {
        self.account_state
            .executors
            .get(candidate_id)
            .is_some_and(|account| account.oauth_client_kind == OAuthClientKind::ExcelBps)
    }

    pub(super) fn basis_points_model_snapshot(&self) -> BasisPointsModelSnapshot {
        let models_by_account = self
            .account_state
            .executors
            .values()
            .filter(|account| account.oauth_client_kind == OAuthClientKind::ExcelBps)
            .map(|account| {
                let models = self
                    .fresh_basis_points_access(&account.id)
                    .into_iter()
                    .flat_map(|access| access.models)
                    .map(|model| crate::model_id_key(&model.id))
                    .collect();
                (account.id.clone(), models)
            })
            .collect();
        BasisPointsModelSnapshot { models_by_account }
    }

    pub(crate) fn fresh_basis_points_access(
        &self,
        candidate_id: &str,
    ) -> Option<BasisPointsModelAccess> {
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
        let candidate_ids = self
            .lock_scheduler()
            .candidates()
            .filter(|candidate| {
                self.is_basis_points_account(&candidate.id)
                    && candidate.is_configured(model, protocols, &scope)
            })
            .map(|candidate| candidate.id.clone())
            .collect::<Vec<_>>();
        candidate_ids.iter().any(|candidate_id| {
            self.cached_basis_points_access(candidate_id)
                .is_some_and(|cached| cached.result.is_err())
        })
    }

    pub(crate) fn basis_points_reasoning_available(
        &self,
        candidate_id: &str,
        model: &str,
        effort: &str,
    ) -> bool {
        !self.is_basis_points_account(candidate_id)
            || self
                .fresh_basis_points_access(candidate_id)
                .and_then(|access| {
                    access
                        .models
                        .into_iter()
                        .find(|entry| entry.id.eq_ignore_ascii_case(model))
                })
                .is_some_and(|entry| entry.supports_reasoning_effort(effort))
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
        let candidate_ids = self.scoped_basis_points_candidates(key, None);
        let refreshes =
            stream::iter(candidate_ids).for_each_concurrent(4, |candidate_id| async move {
                self.refresh_missing_basis_points_access(&candidate_id)
                    .await;
            });
        let _ = tokio::time::timeout(Duration::from_secs(12), refreshes).await;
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
                .any(|account| account.oauth_client_kind == OAuthClientKind::ExcelBps)
        {
            return;
        }
        let Some(model) = self.resolve_configured_model(key, requested_model, protocols) else {
            self.refresh_basis_points_access(key).await;
            return;
        };
        let scope = key.scope_snapshot();
        if !self
            .lock_scheduler()
            .candidates()
            .any(|candidate| candidate.is_catalog_visible(&model, protocols, &scope))
        {
            self.refresh_basis_points_access(key).await;
            return;
        }
        let candidates = self.scoped_basis_points_candidates(key, Some((&model, protocols)));
        let mut pending = candidates
            .iter()
            .filter(|id| self.cached_basis_points_access(id).is_none())
            .cloned()
            .collect::<Vec<_>>();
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
            self.lock_scheduler().candidates().any(|candidate| {
                response_owner.is_none_or(|owner| candidate.id == owner)
                    && candidate.is_eligible(&model, protocols, &scope, super::runtime_now_ms())
                    && fresh.model_available(&candidate.id, &model)
            })
        };
        let guard = self
            .account_state
            .access_prefetch
            .clone()
            .try_lock_owned()
            .ok();
        if ready() && guard.is_none() {
            return;
        }
        let runtime = self.clone();
        let mut refreshes = stream::iter(pending.into_iter().map(move |candidate_id| {
            let runtime = runtime.clone();
            async move {
                runtime
                    .refresh_missing_basis_points_access(&candidate_id)
                    .await;
            }
        }))
        .buffer_unordered(4)
        .boxed();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        // A cold request needs one freshly authorized route, not the slowest
        // account in the pool. Finish warming peers without delaying dispatch.
        while !ready() {
            if !matches!(
                tokio::time::timeout_at(deadline, refreshes.next()).await,
                Ok(Some(()))
            ) {
                return;
            }
        }
        if let Some(guard) = guard {
            tokio::spawn(async move {
                let _guard = guard;
                let _ = tokio::time::timeout_at(deadline, refreshes.collect::<Vec<_>>()).await;
            });
        }
    }

    fn scoped_basis_points_candidates(
        &self,
        key: &AuthenticatedKey,
        model: Option<(&str, &[crate::WireApi])>,
    ) -> Vec<String> {
        let scope = key.scope_snapshot();
        {
            let scheduler = self.lock_scheduler();
            let model = model.filter(|&(model, protocols)| {
                scheduler
                    .candidates()
                    .any(|candidate| candidate.is_catalog_visible(model, protocols, &scope))
            });
            self.account_state
                .executors
                .values()
                .filter(|account| {
                    account.oauth_client_kind == OAuthClientKind::ExcelBps
                        && scheduler.candidate(&account.id).is_some_and(|candidate| {
                            candidate.is_discovery_visible(&scope)
                                && model.is_none_or(|(model, protocols)| {
                                    candidate.is_configured(model, protocols, &scope)
                                })
                        })
                })
                .map(|account| account.id.clone())
                .collect::<Vec<_>>()
        }
    }

    pub(super) async fn read_basis_points_access(
        &self,
        candidate_id: &str,
        prepared: &PreparedAuthorization,
    ) -> Result<BasisPointsModelAccess, ModelDiscoveryFailure> {
        let account = self
            .account_state
            .executors
            .get(candidate_id)
            .ok_or_else(|| failure(ModelDiscoveryFailureCode::InvalidAccountId, false))?;
        let revision = prepared
            .token_revision
            .as_ref()
            .ok_or_else(|| failure(ModelDiscoveryFailureCode::InvalidAccessToken, false))?;
        let _refresh = account.basis_points_access_refresh.lock().await;
        if let Some(cached) = self
            .cached_basis_points_access(candidate_id)
            .filter(|cache| cache.revision == *revision)
        {
            return cached.result;
        }
        let result = self.fetch_basis_points_access(candidate_id, prepared).await;
        let _guard = prepared
            .dispatch_guard(self, candidate_id)
            .ok_or_else(|| failure(ModelDiscoveryFailureCode::Transport, true))?;
        let cache_ttl = match &result {
            Ok(access) => {
                if !self.update_account_models(candidate_id, &access.model_ids()) {
                    return Err(failure(ModelDiscoveryFailureCode::Transport, true));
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
            .ok_or_else(|| failure(ModelDiscoveryFailureCode::InvalidAccountId, false))?;
        let url = basis_points_access_url(&account.basis_points_url)
            .ok_or_else(|| failure(ModelDiscoveryFailureCode::InvalidEndpoint, false))?;
        if prepared.dispatch_guard(self, candidate_id).is_none() {
            return Err(failure(ModelDiscoveryFailureCode::Transport, true));
        }
        let response = account
            .clients
            .http
            .get(url)
            .headers(basis_points_headers(
                &account.chatgpt_account_id,
                account.chatgpt_user_id.as_deref(),
                account.basis_points_headers.as_ref(),
            ))
            .header(prepared.header_name.clone(), prepared.authorization.clone())
            .header(reqwest::header::ACCEPT, "application/json")
            .timeout(ACCESS_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                failure(
                    if error.is_timeout() {
                        ModelDiscoveryFailureCode::Timeout
                    } else {
                        ModelDiscoveryFailureCode::Transport
                    },
                    true,
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            let code = match status.as_u16() {
                401 => ModelDiscoveryFailureCode::Unauthorized,
                403 => ModelDiscoveryFailureCode::Forbidden,
                404 => ModelDiscoveryFailureCode::EndpointNotFound,
                429 => ModelDiscoveryFailureCode::RateLimited,
                _ if status.is_server_error() => ModelDiscoveryFailureCode::Upstream,
                _ => ModelDiscoveryFailureCode::HttpStatus,
            };
            let header_delay =
                crate::transport::retry_after_ms(response.headers(), std::time::SystemTime::now());
            // Keep bounded error bodies only long enough to extract a retry
            // deadline; malformed bodies must not replace the proven status.
            return Err(ModelDiscoveryFailure {
                code,
                retryable: status.as_u16() == 429 || status.is_server_error(),
                http_status: Some(status.as_u16()),
                retry_after_ms: header_delay,
            });
        }
        let bytes = crate::transport::collect_limited(response, MAX_BASIS_POINTS_ACCESS_BYTES)
            .await
            .map_err(|error| {
                failure(
                    match error {
                        crate::Error::UpstreamBodyTooLarge => {
                            ModelDiscoveryFailureCode::ResponseTooLarge
                        }
                        crate::Error::Upstream(error) if error.is_timeout() => {
                            ModelDiscoveryFailureCode::Timeout
                        }
                        _ => ModelDiscoveryFailureCode::Transport,
                    },
                    true,
                )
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
        let Some(available) = access
            .models
            .iter()
            .find(|entry| entry.id.eq_ignore_ascii_case(model))
        else {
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
