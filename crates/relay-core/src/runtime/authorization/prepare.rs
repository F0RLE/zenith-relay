use super::super::{
    AuthorizedRequestError, ChatGptAccountExecutor, ExecutorPrepareError, GatewayRuntime,
    PreparedAuthorization,
};
use crate::accounts::TokenAuthorityError;
use crate::providers::chatgpt::{
    AgentIdentityCredential, AgentIdentityError, is_agent_identity_task_invalid_response,
};
use crate::{CandidateHealth, SourceConnector, SourceProtocolBinding};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use std::sync::atomic::Ordering;

impl GatewayRuntime {
    pub(crate) async fn prepare_route_authorization(
        &self,
        route: &crate::runtime::ExecutorRoute,
        now_ms: u64,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        if route.account_id.is_none() {
            return self.prepare_source_authorization(&route.candidate_id, route.binding_key());
        }
        self.prepare_authorization(&route.candidate_id, now_ms)
            .await
    }

    pub(in crate::runtime) fn prepare_source_authorization(
        &self,
        candidate_id: &str,
        binding_key: crate::SourceProtocolBindingKey,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        let source = self
            .source_state
            .candidate(candidate_id)
            .ok_or(ExecutorPrepareError::Authentication)?;
        if source.rejected_child.get().is_some() {
            return Err(ExecutorPrepareError::Authentication);
        }
        let binding = source
            .connector
            .binding_for(binding_key)
            .ok_or(ExecutorPrepareError::Authentication)?;
        Ok(source_authorization(&source.connector, binding))
    }

    pub(crate) async fn prepare_authorization(
        &self,
        candidate_id: &str,
        now_ms: u64,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        if let Some(source) = self.source_state.candidate(candidate_id) {
            // A route can be omitted only when all client projections use
            // one upstream contract and therefore identical authorization.
            let first = source
                .connector
                .protocol_bindings()
                .first()
                .ok_or(ExecutorPrepareError::Authentication)?;
            if source.offers_other_upstream(first.upstream_protocol()) {
                return Err(ExecutorPrepareError::Authentication);
            }
            return Ok(source_authorization(&source.connector, first));
        }
        let account = self.require_active_account(candidate_id)?;
        if account
            .agent_identity
            .read()
            .map_err(|_| ExecutorPrepareError::Transient)?
            .is_some()
        {
            match account.ensure_agent_identity_task(None).await {
                Ok(agent) => {
                    return Ok(PreparedAuthorization {
                        header_name: AUTHORIZATION,
                        authorization: agent
                            .authorization(now_ms)
                            .map_err(|_| ExecutorPrepareError::InvalidCredential)?,
                        identity: Some(
                            account
                                .identity
                                .with_configured_client_version()
                                .map_err(|_| ExecutorPrepareError::InvalidCredential)?,
                        ),
                        token_generation: None,
                        token_status: None,
                        token_revision: None,
                        agent_task_id: agent.task_id().map(str::to_string),
                        agent_credential_fingerprint: Some(agent_credential_fingerprint(&agent)),
                        agent_identity_revision: Some(
                            account.agent_identity_revision.load(Ordering::Acquire),
                        ),
                    });
                }
                Err(error) => account.require_oauth_fallback(error).await?,
            }
        }
        self.prepare_oauth_authorization(candidate_id, account, now_ms)
            .await
    }

    async fn prepare_oauth_authorization(
        &self,
        candidate_id: &str,
        account: &ChatGptAccountExecutor,
        now_ms: u64,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        let prepared = self
            .prepare_current_oauth_token(candidate_id, account, now_ms)
            .await?;
        let Ok(mut authorization) =
            HeaderValue::from_str(&format!("Bearer {}", prepared.tokens.access_token()))
        else {
            let _guard = prepared
                .dispatch_revision
                .guard()
                .ok_or(ExecutorPrepareError::Transient)?;
            self.set_candidate_health(candidate_id, CandidateHealth::Unhealthy);
            return Err(ExecutorPrepareError::InvalidCredential);
        };
        authorization.set_sensitive(true);
        Ok(PreparedAuthorization {
            header_name: AUTHORIZATION,
            authorization,
            identity: if account.transport() == crate::runtime::AccountTransport::Siwc {
                None
            } else {
                Some(
                    account
                        .identity
                        .with_configured_client_version()
                        .map_err(|_| ExecutorPrepareError::InvalidCredential)?,
                )
            },
            token_generation: Some(prepared.tokens.generation()),
            token_status: Some(prepared.status),
            token_revision: Some(prepared.dispatch_revision),
            agent_task_id: None,
            agent_credential_fingerprint: None,
            agent_identity_revision: None,
        })
    }

    async fn prepare_current_oauth_token(
        &self,
        candidate_id: &str,
        account: &ChatGptAccountExecutor,
        now_ms: u64,
    ) -> std::result::Result<crate::accounts::PreparedToken, ExecutorPrepareError> {
        // Re-read one replacement registration before dispatch. Never refresh
        // the retired grant again or turn repeated login churn into an unbounded wait.
        // A replacement's expiry must include time spent waiting for the old refresh.
        let started = std::time::Instant::now();
        for _ in 0..2 {
            if !account.active.load(Ordering::Acquire) {
                return Err(ExecutorPrepareError::Authentication);
            }
            match account
                .token_authority
                .prepare_for_host(
                    &account.id,
                    now_ms.saturating_add(started.elapsed().as_millis() as u64),
                    account.refresh_skew_ms,
                    account.refresh_adapter.clone(),
                    account.persistence_adapter.clone(),
                    crate::accounts::RenewalOrigin::Gateway,
                )
                .await
            {
                Ok(prepared) => return Ok(prepared),
                Err(failure) => {
                    let Some(revision) = failure.revision else {
                        return Err(classify_token_authority_error(failure.error));
                    };
                    let Some(_guard) = revision.guard() else {
                        continue;
                    };
                    let health = match &failure.error {
                        TokenAuthorityError::RequiresReauth(_) => {
                            Some(CandidateHealth::ReauthRequired)
                        }
                        TokenAuthorityError::AccessTokenExpired
                        | TokenAuthorityError::AccountNotFound
                        | TokenAuthorityError::InvalidAccountId => Some(CandidateHealth::Unhealthy),
                        _ => None,
                    };
                    if let Some(health) = health {
                        self.set_candidate_health(candidate_id, health);
                    }
                    return Err(classify_token_authority_error(failure.error));
                }
            }
        }
        Err(ExecutorPrepareError::Transient)
    }

    pub(crate) async fn refresh_authorization_after_unauthorized(
        &self,
        candidate_id: &str,
        rejected: &PreparedAuthorization,
        now_ms: u64,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        let account = self.require_active_account(candidate_id)?;
        let revision = rejected
            .token_revision
            .as_ref()
            .ok_or(ExecutorPrepareError::InvalidCredential)?;
        account
            .token_authority
            .invalidate_access_revision_and_persist(
                &account.id,
                revision,
                now_ms,
                account.persistence_adapter.as_ref(),
            )
            .await
            .map_err(classify_token_authority_error)?;
        self.prepare_authorization(candidate_id, now_ms).await
    }

    pub(crate) async fn refresh_agent_identity_task_after_unauthorized(
        &self,
        candidate_id: &str,
        expected_task_id: &str,
        now_ms: u64,
    ) -> std::result::Result<PreparedAuthorization, ExecutorPrepareError> {
        let account = self.require_active_account(candidate_id)?;
        match account
            .ensure_agent_identity_task(Some(expected_task_id))
            .await
        {
            Ok(_) => self.prepare_authorization(candidate_id, now_ms).await,
            Err(error) => {
                account.require_oauth_fallback(error).await?;
                self.prepare_oauth_authorization(candidate_id, account, now_ms)
                    .await
            }
        }
    }

    fn require_active_account(
        &self,
        candidate_id: &str,
    ) -> std::result::Result<&ChatGptAccountExecutor, ExecutorPrepareError> {
        self.account_state
            .executors
            .get(candidate_id)
            .filter(|account| account.active.load(Ordering::Acquire))
            .ok_or(ExecutorPrepareError::Authentication)
    }
}

fn source_authorization(
    connector: &SourceConnector,
    binding: &SourceProtocolBinding,
) -> PreparedAuthorization {
    let (header_name, authorization) = connector.authorization_for_binding(binding);
    PreparedAuthorization {
        header_name,
        authorization,
        identity: None,
        token_generation: None,
        token_status: None,
        token_revision: None,
        agent_task_id: None,
        agent_credential_fingerprint: None,
        agent_identity_revision: None,
    }
}

impl ChatGptAccountExecutor {
    async fn require_oauth_fallback(
        &self,
        agent_error: ExecutorPrepareError,
    ) -> std::result::Result<(), ExecutorPrepareError> {
        self.token_authority
            .with_current_authorization(&self.id, |_, _| ())
            .await
            .ok_or(agent_error)
    }

    async fn ensure_agent_identity_task(
        &self,
        expected_task_id: Option<&str>,
    ) -> std::result::Result<AgentIdentityCredential, ExecutorPrepareError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(ExecutorPrepareError::Authentication);
        }
        let (agent_identity, ready) = self.current_agent_identity(expected_task_id)?;
        if ready {
            return Ok(agent_identity);
        }

        let _guard = self.agent_task_lock.lock().await;
        let (agent_identity, ready) = self.current_agent_identity(expected_task_id)?;
        if ready {
            return Ok(agent_identity);
        }
        let task_id = agent_identity
            .register_task(&self.clients.http)
            .await
            .map_err(classify_agent_identity_error)?;
        let task_id = self
            .persistence_adapter
            .persist_agent_task_id_for_identity(&self.id, &agent_identity, &task_id)
            .await
            .map_err(|_| ExecutorPrepareError::Persistence)?;
        let updated = agent_identity
            .with_task_id(task_id)
            .map_err(|_| ExecutorPrepareError::InvalidCredential)?;
        if !self.active.load(Ordering::Acquire) {
            return Err(ExecutorPrepareError::Authentication);
        }
        let mut identity = self
            .agent_identity
            .write()
            .map_err(|_| ExecutorPrepareError::Transient)?;
        *identity = Some(updated.clone());
        self.agent_identity_revision.fetch_add(1, Ordering::Release);
        Ok(updated)
    }

    fn current_agent_identity(
        &self,
        expected_task_id: Option<&str>,
    ) -> std::result::Result<(AgentIdentityCredential, bool), ExecutorPrepareError> {
        let agent_identity = self
            .agent_identity
            .read()
            .map_err(|_| ExecutorPrepareError::Transient)?
            .clone()
            .ok_or(ExecutorPrepareError::Authentication)?;
        let ready = agent_identity.task_id().is_some()
            && expected_task_id.is_none_or(|expected| agent_identity.task_id() != Some(expected));
        Ok((agent_identity, ready))
    }
}

fn classify_agent_identity_error(error: AgentIdentityError) -> ExecutorPrepareError {
    match error {
        AgentIdentityError::RegistrationTransport => ExecutorPrepareError::Transient,
        AgentIdentityError::RegistrationRejected => ExecutorPrepareError::Authentication,
        _ => ExecutorPrepareError::InvalidCredential,
    }
}

pub(super) async fn inspect_agent_identity_unauthorized(
    response: reqwest::Response,
) -> std::result::Result<(reqwest::Response, bool), AuthorizedRequestError> {
    let status = response.status();
    let version = response.version();
    let headers = response.headers().clone();
    let response_body = response
        .bytes()
        .await
        .map_err(AuthorizedRequestError::Transport)?;
    let invalid = is_agent_identity_task_invalid_response(status.as_u16(), &response_body);
    let mut restored = axum::http::Response::builder()
        .status(status)
        .version(version)
        .body(reqwest::Body::from(response_body))
        .map_err(|_| AuthorizedRequestError::NotReplayable)?;
    *restored.headers_mut() = headers;
    Ok((reqwest::Response::from(restored), invalid))
}

// Agent assertions are signed anew each second. Bind state to their credential
// and task, not the timestamp/signature of an individual request.
pub(super) fn agent_credential_fingerprint(agent: &AgentIdentityCredential) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"relay-agent-turn-state-v1");
    for part in [
        agent.private_key(),
        agent.runtime_id(),
        agent.task_id().unwrap_or_default(),
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    digest.finalize().into()
}

fn classify_token_authority_error(error: TokenAuthorityError) -> ExecutorPrepareError {
    match error {
        TokenAuthorityError::RequiresReauth(
            crate::accounts::ReauthReason::TokenRotationRecoveryRequired,
        ) => ExecutorPrepareError::RotationRecoveryRequired,
        TokenAuthorityError::RefreshFailed(ref code)
            if code == "siwc_rotation_store_unavailable" =>
        {
            ExecutorPrepareError::CredentialStoreUnavailable
        }
        TokenAuthorityError::AccessTokenExpired
        | TokenAuthorityError::RequiresReauth(_)
        | TokenAuthorityError::AccountNotFound
        | TokenAuthorityError::InvalidAccountId => ExecutorPrepareError::Authentication,
        TokenAuthorityError::PersistenceRequired | TokenAuthorityError::PersistenceFailed(_) => {
            ExecutorPrepareError::Persistence
        }
        TokenAuthorityError::RefreshFailed(_)
        | TokenAuthorityError::RefreshDeferred { .. }
        | TokenAuthorityError::InvalidCapacity
        | TokenAuthorityError::CapacityReached => ExecutorPrepareError::Transient,
    }
}
