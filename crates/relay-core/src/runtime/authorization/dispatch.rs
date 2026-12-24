use super::super::{
    AuthorizationIdentityPolicy, AuthorizationIncarnation, AuthorizedRequestError,
    AuthorizedResponse, CodexTurnStateScope, ExecutorPrepareError, GatewayRuntime,
    PreparedAuthorization, runtime_now_ms,
};
use super::AuthorizationDispatch;
use super::prepare::{agent_credential_fingerprint, inspect_agent_identity_unauthorized};
use super::rejection::{self, Format};
use crate::accounts::TokenDispatchRevisionGuard;
use crate::conversation::{ConversationScope, LogicalConversation};
use crate::providers::chatgpt::AgentIdentityCredential;
use crate::providers::partner::AuthorizationRevision;
use crate::scheduler::rotation::{DispatchCharge, DispatchStartError};
use reqwest::StatusCode;
use std::sync::RwLockReadGuard;
use std::sync::atomic::Ordering;

pub(in crate::runtime) struct PreparedAuthorizationDispatchGuard<'a> {
    _token: Option<TokenDispatchRevisionGuard<'a>>,
    _agent: Option<RwLockReadGuard<'a, Option<AgentIdentityCredential>>>,
    _plan: Option<RwLockReadGuard<'a, Option<String>>>,
}

enum AuthorizationRepair<'a> {
    AgentTask(&'a str),
    OAuth,
}

pub(super) fn dispatch_start_error(error: DispatchStartError) -> AuthorizedRequestError {
    if error == DispatchStartError::BudgetExhausted {
        AuthorizedRequestError::DispatchBudgetExhausted
    } else {
        AuthorizedRequestError::Prepare(ExecutorPrepareError::Transient)
    }
}

impl GatewayRuntime {
    pub(crate) async fn send_authorized_request(
        &self,
        candidate_id: &str,
        request: reqwest::RequestBuilder,
        dispatch: AuthorizationDispatch<'_>,
    ) -> std::result::Result<AuthorizedResponse, AuthorizedRequestError> {
        self.send_authorized_request_with_binding(candidate_id, request, dispatch, None, None)
            .await
    }

    pub(crate) async fn send_codex_model_manifest(
        &self,
        candidate_id: &str,
        url: url::Url,
        client_version: &str,
    ) -> Result<AuthorizedResponse, AuthorizedRequestError> {
        let request = self
            .request_client(candidate_id)
            .get(url)
            .timeout(std::time::Duration::from_secs(10));
        self.send_authorized_request(
            candidate_id,
            request,
            AuthorizationDispatch {
                client_version: Some(client_version),
                identity_policy: AuthorizationIdentityPolicy::RelayCodex,
                turn_scope: None,
                budget: None,
                lease: None,
                usage_event: None,
            },
        )
        .await
    }

    fn prepare_source_request(
        &self,
        route: &crate::runtime::ExecutorRoute,
        request: reqwest::RequestBuilder,
        dialog: crate::providers::partner::Dialog<'_>,
        replay: Option<ConversationScope<'_>>,
        conversion_limit: Option<usize>,
    ) -> Result<(reqwest::RequestBuilder, Option<ResponseDecoder>), AuthorizedRequestError> {
        if route.account_id.is_none()
            && let Some(source) = self.source_state.candidate(&route.candidate_id)
        {
            if let Some(claude) = source.connector.claude_executor(route.binding_key()) {
                let (request, decoder) = claude
                    .prepare_bounded(request, conversion_limit)
                    .ok_or(AuthorizedRequestError::UnsupportedPartnerRequest)?;
                return Ok((request, decoder.map(ResponseDecoder::Claude)));
            }
            if let Some(rpc) = source.connector.rpc() {
                let (request, decoder) = rpc
                    .prepare_bounded(request, &route.source_model, dialog, conversion_limit)
                    .map_err(|_| AuthorizedRequestError::UnsupportedPartnerRequest)?;
                return Ok((request, Some(ResponseDecoder::Rpc(decoder))));
            }
            if let Some(provider) = source.connector.partner() {
                let request = crate::providers::partner::client::prepare_dialog(
                    provider,
                    source.connector.partner_credential(),
                    &source.connector.id,
                    request,
                    dialog,
                )
                .ok_or(AuthorizedRequestError::UnsupportedPartnerRequest)?;
                if provider == crate::providers::partner::Provider::GoogleUltra {
                    let (request, decoder) =
                        crate::providers::partner::google_ultra_replay::prepare(request, replay)
                            .ok_or(AuthorizedRequestError::UnsupportedPartnerRequest)?;
                    return Ok((request, decoder.map(ResponseDecoder::GoogleUltra)));
                }
                return Ok((request, None));
            }
        }
        Ok((request, None))
    }

    /// Wait for the host's checkpoint, not the subsequent key exchange.
    /// No bearer, parent or request crosses this notification boundary.
    pub fn set_muse_rejection_callback<F>(
        &self,
        notify: impl Fn(
            &str,
            crate::providers::partner::MuseRejection,
            Option<AuthorizationRevision>,
        ) -> F
        + Send
        + Sync
        + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let _ = self
            .muse_rejected
            .set(Box::new(move |source, child, revision| {
                Box::pin(notify(source, child, revision))
            }));
    }

    pub(crate) async fn send_authorized_request_for_route(
        &self,
        route: &crate::runtime::ExecutorRoute,
        key: &crate::runtime::AuthenticatedKey,
        request: reqwest::RequestBuilder,
        dispatch: AuthorizationDispatch<'_>,
        expected: Option<&AuthorizationIncarnation>,
    ) -> std::result::Result<AuthorizedResponse, AuthorizedRequestError> {
        let dialog = crate::providers::partner::Dialog {
            workspace: "",
            owner: &key.id,
            context: route
                .attempt
                .client_context_id
                .as_deref()
                .filter(|_| route.attempt.explicit_dialog),
        };
        let replay = LogicalConversation::desktop(dialog.owner, dialog.context).and_then(|id| {
            let source = self.source_state.candidate(&route.candidate_id)?;
            id.bind(
                &source.connector.id,
                source.authorization_revision,
                &route.source_model,
                route.upstream_url.as_str(),
            )
        });
        let (request, decoder) =
            self.prepare_source_request(route, request, dialog, replay, None)?;
        let mut result = self
            .send_authorized_request_with_binding(
                &route.candidate_id,
                request,
                dispatch,
                route.account_id.is_none().then(|| route.binding_key()),
                expected,
            )
            .await?;
        if matches!(result.response.status().as_u16(), 401 | 403)
            && route.account_id.is_none()
            && let Some(notify) = self.muse_rejected.get()
            && let Some(source) = self.source_state.candidate(&route.candidate_id)
            && source.connector.partner() == Some(crate::providers::partner::Provider::MuseCode)
            && let Some(child) = crate::providers::partner::MuseRejection::for_child(
                source.connector.partner_credential(),
            )
        {
            // Concurrent rejections must all wait for a checkpoint. The host
            // compares the sealed grant before writing or scheduling a mint.
            let _ = source.rejected_child.set(child);
            notify(&route.source_id, child, source.authorization_revision).await;
        }
        if let Some(decoder) = decoder {
            result.response = decoder.response(result.response);
        }
        Ok(result)
    }

    /// Send an attachment upload or read-only catalog continuation on its exact
    /// OAuth incarnation. No fallback, owner switch, or authorization replay occurs.
    pub(crate) async fn send_account_request_with_owner(
        &self,
        candidate_id: &str,
        request: reqwest::RequestBuilder,
        dispatch: AuthorizationDispatch<'_>,
        expected: &AuthorizationIncarnation,
    ) -> std::result::Result<AuthorizedResponse, AuthorizedRequestError> {
        if !self.is_basis_points_account(candidate_id) && !self.is_siwc_account(candidate_id) {
            return Err(AuthorizedRequestError::NotReplayable);
        }
        self.send_authorized_request_with_binding(
            candidate_id,
            request,
            dispatch,
            None,
            Some(expected),
        )
        .await
    }

    async fn send_authorized_request_with_binding(
        &self,
        candidate_id: &str,
        request: reqwest::RequestBuilder,
        dispatch: AuthorizationDispatch<'_>,
        binding: Option<crate::SourceProtocolBindingKey>,
        expected: Option<&AuthorizationIncarnation>,
    ) -> std::result::Result<AuthorizedResponse, AuthorizedRequestError> {
        let budget = dispatch.budget;
        let first_request = request
            .try_clone()
            .ok_or(AuthorizedRequestError::NotReplayable)?;
        let authorization_started = self.diagnostics_enabled().then(std::time::Instant::now);
        let prepared = if let Some(binding) = binding {
            self.prepare_source_authorization(candidate_id, binding)
                .map_err(AuthorizedRequestError::Prepare)?
        } else if budget.is_some_and(|budget| !budget.is_image_generation())
            && self.is_basis_points_account(candidate_id)
        {
            self.prepare_basis_points_authorization(candidate_id)
                .await?
        } else {
            self.prepare_authorization(candidate_id, runtime_now_ms())
                .await
                .map_err(AuthorizedRequestError::Prepare)?
        };
        if expected.is_some_and(|expected| *expected != prepared.incarnation()) {
            return Err(AuthorizedRequestError::NotReplayable);
        }
        let authorization_ms =
            authorization_started.map(|start| start.elapsed().as_millis() as u64);
        let upstream_response = self
            .send_prepared_authorization(
                candidate_id,
                first_request,
                &prepared,
                dispatch,
                None,
                authorization_ms,
            )
            .await?;
        if upstream_response.status() != StatusCode::UNAUTHORIZED {
            return Ok(self.accept_authorized_response(candidate_id, upstream_response, &prepared));
        }
        let agent_task = prepared.agent_task_id.as_deref();
        let is_image = !endpoint_observes_codex_quota(upstream_response.url().path());
        let may_renew = prepared.token_generation.is_some()
            && !self.is_siwc_account(candidate_id)
            && !self.is_basis_points_account(candidate_id);
        let upstream_response = if let Some(budget) = budget
            && (agent_task.is_some()
                || may_renew
                || is_image && prepared.token_generation.is_some())
        {
            let format = if is_image {
                Format::Image
            } else {
                Format::Text
            };
            let (response, proof) =
                rejection::inspect(upstream_response, budget, format, agent_task.is_some()).await;
            if !proof.pre_execution || agent_task.is_some() && !proof.invalid_agent_task {
                return Ok(self.accept_authorized_response(candidate_id, response, &prepared));
            }
            response
        } else if agent_task.is_some() {
            let (unauthorized_response, invalid_task) =
                inspect_agent_identity_unauthorized(upstream_response).await?;
            if !invalid_task {
                return Ok(self.accept_authorized_response(
                    candidate_id,
                    unauthorized_response,
                    &prepared,
                ));
            }
            unauthorized_response
        } else {
            upstream_response
        };
        let repair = if let Some(task_id) = agent_task {
            AuthorizationRepair::AgentTask(task_id)
        } else if prepared.token_generation.is_none() || self.is_siwc_account(candidate_id) {
            // Return source and SIWC refusals without replay.
            return Ok(self.accept_authorized_response(candidate_id, upstream_response, &prepared));
        } else if self.is_basis_points_account(candidate_id) {
            let account = self.account_state.executors.get(candidate_id).ok_or(
                AuthorizedRequestError::Prepare(ExecutorPrepareError::Authentication),
            )?;
            let revision =
                prepared
                    .token_revision
                    .as_ref()
                    .ok_or(AuthorizedRequestError::Prepare(
                        ExecutorPrepareError::InvalidCredential,
                    ))?;
            account
                .token_authority
                .invalidate_access_revision_and_persist(
                    candidate_id,
                    revision,
                    runtime_now_ms(),
                    account.persistence_adapter.as_ref(),
                )
                .await
                .map_err(|_| AuthorizedRequestError::Prepare(ExecutorPrepareError::Persistence))?;
            // Keep the Excel refresh token and the original refusal. The next
            // request prepares a fresh bearer; this response is never replayed.
            return Ok(self.accept_authorized_response(candidate_id, upstream_response, &prepared));
        } else {
            AuthorizationRepair::OAuth
        };

        // Preserve the actual 401 when the original budget cannot dispatch again.
        if budget.is_some_and(|budget| !budget.can_dispatch()) {
            return Ok(AuthorizedResponse {
                response: upstream_response,
                account_token_generation: prepared.token_generation,
                authorization_incarnation: prepared.incarnation(),
            });
        }
        self.record_authorization_replay(dispatch, prepared.token_generation, &upstream_response);
        drop(upstream_response);
        if let Some(budget) = budget {
            budget.observe_rejection();
        }
        let fence = if matches!(repair, AuthorizationRepair::OAuth) {
            self.fence_execution(candidate_id)
        } else {
            None
        };
        let authorization_started = self.diagnostics_enabled().then(std::time::Instant::now);
        let refreshed = match repair {
            AuthorizationRepair::AgentTask(task_id) => {
                self.refresh_agent_identity_task_after_unauthorized(
                    candidate_id,
                    task_id,
                    runtime_now_ms(),
                )
                .await
            }
            AuthorizationRepair::OAuth => {
                self.refresh_authorization_after_unauthorized(
                    candidate_id,
                    &prepared,
                    runtime_now_ms(),
                )
                .await
            }
        }
        .map_err(AuthorizedRequestError::Prepare)?;
        // Release the OAuth admission fence before redispatching on the same lease.
        drop(fence);
        let authorization_ms =
            authorization_started.map(|start| start.elapsed().as_millis() as u64);
        let refreshed_response = self
            .send_prepared_authorization(
                candidate_id,
                request,
                &refreshed,
                dispatch,
                None,
                authorization_ms,
            )
            .await?;
        Ok(self.accept_authorized_response(candidate_id, refreshed_response, &refreshed))
    }

    pub(super) fn accept_authorized_response(
        &self,
        candidate_id: &str,
        response: reqwest::Response,
        prepared: &PreparedAuthorization,
    ) -> AuthorizedResponse {
        if endpoint_observes_codex_quota(response.url().path()) {
            self.observe_codex_quota_headers(
                candidate_id,
                prepared.token_generation,
                prepared.token_revision.as_ref(),
                response.status(),
                response.headers(),
                runtime_now_ms(),
            );
        }
        AuthorizedResponse {
            response,
            account_token_generation: prepared.token_generation,
            authorization_incarnation: prepared.incarnation(),
        }
    }

    fn record_authorization_replay(
        &self,
        dispatch: AuthorizationDispatch<'_>,
        generation: Option<u64>,
        response: &reqwest::Response,
    ) {
        let Some((mut event, started)) = dispatch.tracked_attempt(generation) else {
            return;
        };
        if event
            .account_id
            .as_deref()
            .is_some_and(|id| !self.account_candidate_is_active(id))
        {
            return;
        }
        event.latency_ms = started.elapsed().as_millis() as u64;
        event.error_category = Some(crate::error_codes::UPSTREAM_UNAUTHORIZED.to_string());
        if let Some(routing) = event.routing.as_mut() {
            routing.attempt_outcome = Some(crate::AttemptOutcome::RetryAuthorization);
            if let Some(transport) = routing.transport.as_mut() {
                transport.request_payload = response
                    .extensions()
                    .get::<crate::usage::RequestPayloadDiagnostics>()
                    .cloned();
            }
        }
        // Audit only: the authorization owner is already repairing this 401.
        // Do not submit a second health/auth vote or reset cache-context state.
        self.observe_request_usage(&mut event);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.usage)(event)));
    }

    pub(crate) fn routing_cookies(
        &self,
        candidate_id: &str,
        prepared: &PreparedAuthorization,
    ) -> Option<std::sync::Arc<super::super::routing_cookies::RoutingCookieJar>> {
        self.account_state
            .executors
            .get(candidate_id)
            .map(|account| {
                account
                    .routing_cookies
                    .for_credential(prepared.turn_state_credential())
            })
    }

    pub(crate) fn guard_turn_state(
        &self,
        headers: &mut reqwest::header::HeaderMap,
        scope: Option<&CodexTurnStateScope<'_>>,
        prepared: &PreparedAuthorization,
    ) {
        if prepared.identity.is_none() {
            return;
        }
        let now_ms = runtime_now_ms();
        let authorization = prepared.incarnation();
        super::super::session_state::request::guard_headers(headers, &|state| {
            scope.is_some_and(|scope| {
                self.codex_turn_state_matches(
                    scope,
                    state,
                    prepared.turn_state_credential(),
                    &authorization,
                    now_ms,
                )
            })
        });
    }

    pub(crate) fn guard_codex_payload(
        &self,
        payload: &mut serde_json::Value,
        scope: Option<&CodexTurnStateScope<'_>>,
        prepared: &PreparedAuthorization,
    ) -> bool {
        if prepared.identity.is_none() {
            return false;
        }
        let now_ms = runtime_now_ms();
        let authorization = prepared.incarnation();
        super::super::session_state::request::guard_payload(payload, &|state| {
            scope.is_some_and(|scope| {
                self.codex_turn_state_matches(
                    scope,
                    state,
                    prepared.turn_state_credential(),
                    &authorization,
                    now_ms,
                )
            })
        })
    }

    pub(crate) fn observe_turn_state(
        &self,
        headers: &reqwest::header::HeaderMap,
        scope: Option<&CodexTurnStateScope<'_>>,
        prepared: &PreparedAuthorization,
    ) {
        if let (Some(scope), Some(turn_state_header)) = (scope, headers.get("x-codex-turn-state")) {
            self.note_codex_turn_state(
                scope,
                turn_state_header.as_bytes(),
                prepared.turn_state_credential(),
                &prepared.incarnation(),
                runtime_now_ms(),
            );
        }
    }

    /// The physical binding stays native. A client conversion has already
    /// prepared its payload and must match this exact physical route.
    pub(crate) async fn send_hosted_text(
        &self,
        route: &crate::runtime::ExecutorRoute,
        adapter: crate::SourceAdapter,
        request: reqwest::RequestBuilder,
        dispatch: AuthorizationDispatch<'_>,
        fence: crate::gateway::hosted::SendFence<'_>,
    ) -> Result<reqwest::Response, AuthorizedRequestError> {
        use crate::SourceAdapter::*;
        use crate::providers::partner::{Provider, rpc};
        let destination_matches = match adapter {
            Native => true,
            ResponsesToMessages
            | ChatCompletionsToMessages
            | GeminiToMessages
            | InteractionsToMessages => {
                crate::providers::claude::is_messages_endpoint(&route.upstream_url)
            }
            ResponsesToGemini
            | ChatCompletionsToGemini
            | MessagesToGemini
            | InteractionsToGemini => [false, true].into_iter().any(|stream| {
                rpc::endpoint(Provider::Antigravity, stream) == Some(route.upstream_url.as_str())
            }),
            MessagesToResponses
            | ChatCompletionsToResponses
            | GeminiToResponses
            | InteractionsToResponses => {
                route.upstream_url.as_str()
                    == format!("{}/responses", crate::providers::keys::KIMI_AI)
            }
            ResponsesToChatCompletions
            | MessagesToChatCompletions
            | GeminiToChatCompletions
            | InteractionsToChatCompletions => {
                Provider::hosted_route(route.upstream_url.as_str())
                    == Some((Provider::KimiAi, crate::WireApi::ChatCompletions))
            }
            ResponsesToInteractions
            | ChatCompletionsToInteractions
            | MessagesToInteractions
            | GeminiToInteractions => {
                route
                    .upstream_url
                    .as_str()
                    .strip_suffix(":createPerUserQuota")
                    .and_then(Provider::hosted_route)
                    == Some((Provider::GoogleUltra, crate::WireApi::GeminiInteractions))
            }
        };
        if route.account_id.is_some()
            || route.adapter != crate::SourceAdapter::Native
            || crate::SourceAdapter::between(fence.attempt.wire_api, route.client_wire_api)
                != Some(adapter)
            || !destination_matches
            || route.source_id != fence.attempt.source_id
            || route.candidate_id != route.source_id
            || route.source_model != fence.attempt.model_id
        {
            return Err(AuthorizedRequestError::NotReplayable);
        }
        let authorization_started = self.diagnostics_enabled().then(std::time::Instant::now);
        let prepared = self
            .prepare_source_authorization(&route.candidate_id, route.binding_key())
            .map_err(AuthorizedRequestError::Prepare)?;
        let authorization_ms =
            authorization_started.map(|start| start.elapsed().as_millis() as u64);
        let admitted_dialog = if route.client_wire_api == crate::WireApi::Gemini {
            fence.attempt.body_binding.dialog_id()
        } else {
            None
        };
        let dialog = crate::providers::partner::Dialog {
            workspace: &fence.attempt.workspace_id,
            owner: &fence.attempt.key_id,
            context: admitted_dialog.as_deref(),
        };
        // A converted Ultra turn already contains the settled, owner-bound
        // native blocks. Never restore another copy from local client hints.
        let replay = LogicalConversation::hosted(dialog.workspace, dialog.owner, dialog.context)
            .and_then(|id| {
                id.bind(
                    &route.source_id,
                    fence
                        .attempt
                        .provider_revision
                        .and_then(AuthorizationRevision::hosted),
                    &route.source_model,
                    route.upstream_url.as_str(),
                )
            });
        let limit = (adapter != crate::SourceAdapter::Native).then_some(
            fence
                .attempt
                .max_input_bytes
                .min(crate::gateway::hosted::HOSTED_TEXT_BODY_BYTES),
        );
        let (request, decoder) =
            self.prepare_source_request(route, request, dialog, replay, limit)?;
        let response = self
            .send_prepared_authorization(
                &route.candidate_id,
                request,
                &prepared,
                dispatch,
                Some(fence),
                authorization_ms,
            )
            .await?;
        Ok(match decoder {
            Some(decoder) => decoder.response(response),
            None => response,
        })
    }

    async fn send_prepared_authorization(
        &self,
        candidate_id: &str,
        request: reqwest::RequestBuilder,
        prepared: &PreparedAuthorization,
        dispatch: AuthorizationDispatch<'_>,
        hosted: Option<crate::gateway::hosted::SendFence<'_>>,
        authorization_ms: Option<u64>,
    ) -> std::result::Result<reqwest::Response, AuthorizedRequestError> {
        let preparation_started = self.diagnostics_enabled().then(std::time::Instant::now);
        let AuthorizationDispatch {
            client_version,
            identity_policy,
            turn_scope: scope,
            budget,
            lease,
            usage_event: _,
        } = dispatch;
        let (client, mut authorized_request) =
            apply_prepared_authorization(request, prepared, client_version, identity_policy)?;
        if self.is_siwc_account(candidate_id) {
            crate::providers::chatgpt::sanitize_siwc_headers(authorized_request.headers_mut());
        }
        if budget.is_some() {
            self.verify_basis_points_request(candidate_id, prepared, &authorized_request)
                .await?;
        }
        if identity_policy == AuthorizationIdentityPolicy::RelayCodex && prepared.identity.is_some()
        {
            self.guard_turn_state(authorized_request.headers_mut(), scope, prepared);
            let json_body = authorized_request
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
            if let Some(body) = authorized_request.body().filter(|_| json_body) {
                let bytes = body
                    .as_bytes()
                    .ok_or(AuthorizedRequestError::NotReplayable)?;
                let mut payload: serde_json::Value = serde_json::from_slice(bytes)
                    .map_err(|_| AuthorizedRequestError::NotReplayable)?;
                if self.guard_codex_payload(&mut payload, scope, prepared) {
                    let scoped_body = serde_json::to_vec(&payload)
                        .map_err(|_| AuthorizedRequestError::NotReplayable)?;
                    *authorized_request.body_mut() = Some(scoped_body.into());
                    authorized_request
                        .headers_mut()
                        .remove(reqwest::header::CONTENT_LENGTH);
                }
            }
        }
        let native_codex_account = self.account_state.executors.contains_key(candidate_id)
            && !self.is_siwc_account(candidate_id)
            && !self.is_basis_points_account(candidate_id)
            && identity_policy == AuthorizationIdentityPolicy::RelayCodex
            && prepared.identity.is_some();
        let diagnostics_mode = dispatch
            .usage_event
            .and_then(|usage| usage.event.routing.as_ref())
            .and_then(|routing| routing.transport.as_ref())
            .map(|transport| transport.mode);
        let (mut authorized_request, mut payload_diagnostics) =
            super::payload::encode(authorized_request, native_codex_account, diagnostics_mode)
                .await;
        let url = authorized_request.url().clone();
        let cookies = if hosted.is_some() || self.is_siwc_account(candidate_id) {
            None
        } else {
            self.routing_cookies(candidate_id, prepared)
        };
        if let Some(cookies) = &cookies {
            cookies.apply(&url, authorized_request.headers_mut());
        }
        let stale_authorization =
            || AuthorizedRequestError::Prepare(ExecutorPrepareError::Transient);
        let headers_deadline = budget
            .filter(|_| !self.is_basis_points_account(candidate_id))
            .and_then(|budget| {
                crate::transport::http_headers_timeout(budget.is_image_generation())
                    .map(|timeout| budget.http_headers_deadline(timeout))
            });
        if headers_deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
            return Err(AuthorizedRequestError::HeadersTimeout);
        }
        let hosted_text = hosted.is_some();
        let hosted_transport = hosted.as_ref().and_then(|fence| fence.transport);
        let observer = hosted
            .as_ref()
            .filter(|fence| fence.authority.observes_sends())
            .map(|fence| (fence.authority, fence.replayed));
        let socket = if let Some(fence) = hosted {
            // No scheduler, scope or credential lock spans a host transaction.
            // The existing local lease/budget checks run again after the ack.
            fence
                .claim()
                .await
                .map_err(AuthorizedRequestError::HostedClaim)?;
            crate::runtime::siwc_socket::PreparedSocket::NotApplicable
        } else {
            self.prepare_siwc_socket(
                candidate_id,
                &authorized_request,
                prepared,
                dispatch,
                diagnostics_mode,
            )
            .await?
        };
        let mut restored_catalog = None;
        let socket_fallback = match socket {
            crate::runtime::siwc_socket::PreparedSocket::NotApplicable => None,
            crate::runtime::siwc_socket::PreparedSocket::Rejected(response) => return Ok(response),
            crate::runtime::siwc_socket::PreparedSocket::HttpFallback {
                rejection,
                diagnostics: fallback,
                restored,
            } => {
                if !budget
                    .expect("SIWC socket requires a budget")
                    .with_budget(|budget| budget.can_dispatch() && budget.can_start_wire())
                    || headers_deadline
                        .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
                {
                    return Ok(rejection);
                }
                if let Some((body, tools)) = restored {
                    payload_diagnostics = diagnostics_mode
                        .map(|mode| crate::usage::RequestPayloadDiagnostics::identity(&body, mode));
                    *authorized_request.body_mut() = Some(body.into());
                    authorized_request
                        .headers_mut()
                        .remove(reqwest::header::CONTENT_LENGTH);
                    restored_catalog = Some(tools);
                }
                authorized_request.headers_mut().insert(
                    reqwest::header::ACCEPT,
                    reqwest::header::HeaderValue::from_static("text/event-stream"),
                );
                Some(fallback)
            }
            crate::runtime::siwc_socket::PreparedSocket::Ready(mut socket) => {
                if headers_deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now())
                {
                    return Err(AuthorizedRequestError::HeadersTimeout);
                }
                // The handshake spent a wire attempt, not a generation. Recheck
                // principal, model, grant and response ownership before the frame.
                dispatch
                    .lease
                    .expect("SIWC socket requires a lease")
                    .begin_rotation_websocket_dispatch_for(
                        prepared,
                        self,
                        Some(socket.peer_close.clone()),
                    )
                    .map_err(dispatch_start_error)?;
                if let Some(payload) = socket.payload_diagnostics.as_mut() {
                    payload.authorization_ms = authorization_ms;
                    payload.socket_dispatch_preparation_ms =
                        preparation_started.map(|start| start.elapsed().as_millis() as u64);
                }
                if let Some((mut event, started)) =
                    dispatch.tracked_attempt(prepared.token_generation)
                {
                    socket.observe_pending(&mut event);
                    self.track_dispatch_usage(event, started);
                }
                return socket.send().await;
            }
        };
        if let Some(budget) = budget {
            if let Some(lease) = lease {
                lease
                    .begin_rotation_http_dispatch_for(prepared, self)
                    .map_err(dispatch_start_error)?;
            } else {
                budget.with_budget(|request_budget| {
                    let _guard = prepared
                        .dispatch_guard(self, candidate_id)
                        .ok_or_else(stale_authorization)?;
                    request_budget
                        .start_dispatch_with_charge(DispatchCharge::GenerationAndWire)
                        .map(|_| ())
                        .ok_or(AuthorizedRequestError::DispatchBudgetExhausted)
                })?;
            }
        } else {
            let _guard = prepared
                .dispatch_guard(self, candidate_id)
                .ok_or_else(stale_authorization)?;
        }
        // This boundary deliberately excludes authorization and body encoding.
        // reqwest does not expose upload completion: do not label this upload time.
        // Desktop pool recovery can replace the client and discard the Hosted pin.
        let http_pool = budget.filter(|_| !hosted_text).and_then(|_| {
            self.http_recovery.select(
                candidate_id,
                &url,
                &client,
                self.request_proxy(candidate_id),
            )
        });
        let client = http_pool.as_ref().map_or(client, |pool| pool.client());
        let http1_only = http_pool.as_ref().is_some_and(|pool| pool.http1_only());
        if http1_only {
            *authorized_request.version_mut() = reqwest::Version::HTTP_11;
        }
        let http3_client = self.http3.select_client(
            &mut authorized_request,
            !hosted_text && budget.is_some() && !http1_only && self.direct_http_route(candidate_id),
            candidate_id,
            &client,
        );
        authorized_request.headers_mut().remove("x-relay-no-http3");
        let using_http3 = http3_client.is_some();
        let client = http3_client.unwrap_or(client);
        // Even a Core build with Desktop support must retain the Hosted client pin.
        #[cfg(all(feature = "desktop-transport", not(test)))]
        let desktop_transport = if hosted_text {
            None
        } else {
            crate::runtime::boring_transport::select(&mut authorized_request, candidate_id)
                .map(|marker| (marker, self.request_proxy(candidate_id).cloned()))
        };
        let gzip_fallback = authorized_request
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_some_and(|value| value == "gzip")
            .then(|| crate::providers::partner::rpc::plain_gzip_fallback(&authorized_request))
            .flatten();
        if let Some(payload) = payload_diagnostics.as_mut() {
            payload.authorization_ms = authorization_ms;
            payload.http_dispatch_preparation_ms =
                preparation_started.map(|start| start.elapsed().as_millis() as u64);
        }
        let send_started = payload_diagnostics
            .as_ref()
            .map(|_| std::time::Instant::now());
        let pending_payload_diagnostics = payload_diagnostics.clone();
        let mut plain_retry_bytes = None;
        let retry = &mut plain_retry_bytes;
        let send = async move {
            if let Some((mut event, started)) = dispatch.tracked_attempt(prepared.token_generation)
            {
                if let Some(transport) = event
                    .routing
                    .as_mut()
                    .and_then(|routing| routing.transport.as_mut())
                {
                    transport.request_payload = pending_payload_diagnostics;
                    if let Some(fallback) = socket_fallback {
                        fallback.observe(transport);
                    }
                }
                self.track_dispatch_usage(event, started);
            }
            let observe = |request: &reqwest::Request, plain: Option<&reqwest::Request>| {
                if let Some((authority, replayed)) = observer
                    && let Some(sample) = crate::gateway::hosted::HostedSendObservation::http(
                        request, plain, replayed,
                    )
                {
                    authority.observe_send(sample);
                }
            };
            observe(&authorized_request, gzip_fallback.as_ref());
            let mut observe_retry = |plain: &reqwest::Request| {
                *retry = plain
                    .body()
                    .and_then(|b| b.as_bytes())
                    .map(|b| b.len() as u64);
                if let (Some(usage), Some(bytes)) = (dispatch.usage_event, *retry) {
                    let attempt = dispatch
                        .budget
                        .map_or(usage.event.attempt, |budget| u16::from(budget.dispatches()));
                    self.observe_pending_dispatch(&usage.event.request_id, attempt, |event| {
                        if let Some(payload) = event
                            .routing
                            .as_mut()
                            .and_then(|r| r.transport.as_mut()?.request_payload.as_mut())
                        {
                            payload.plain_retry_bytes = Some(bytes);
                        }
                    });
                }
                observe(plain, None);
            };
            if let Some(transport) = hosted_transport {
                // The claim and local wire budget are already committed.
                // A failed exchange is never permission to take another path,
                // except the single uncompressed replay after a pre-execution
                // 415 rejection of the gzip envelope.
                let response = transport
                    .exchange(authorized_request)
                    .await
                    .map_err(|_| AuthorizedRequestError::NotReplayable);
                if response
                    .as_ref()
                    .is_ok_and(|response| response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE)
                    && let Some(plain) = gzip_fallback
                {
                    drop(response);
                    observe_retry(&plain);
                    return transport
                        .exchange(plain)
                        .await
                        .map_err(|_| AuthorizedRequestError::NotReplayable);
                }
                return response;
            }
            #[cfg(all(feature = "desktop-transport", not(test)))]
            if let Some((marker, proxy)) = desktop_transport {
                let response = crate::runtime::boring_transport::execute(
                    authorized_request,
                    &marker,
                    proxy.as_ref(),
                )
                .await
                .map_err(|error| AuthorizedRequestError::TransportBoring {
                    connect: error.connect,
                });
                if response
                    .as_ref()
                    .is_ok_and(|response| response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE)
                    && let Some(plain) = gzip_fallback
                {
                    drop(response);
                    observe_retry(&plain);
                    return crate::runtime::boring_transport::execute(
                        plain,
                        &marker,
                        proxy.as_ref(),
                    )
                    .await
                    .map_err(|error| AuthorizedRequestError::TransportBoring {
                        connect: error.connect,
                    });
                }
                return response;
            }
            let response = crate::runtime::http3::execute(&client, authorized_request).await;
            if response
                .as_ref()
                .is_ok_and(|response| response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE)
                && let Some(plain) = gzip_fallback
            {
                drop(response);
                observe_retry(&plain);
                return crate::runtime::http3::execute(&client, plain).await;
            }
            response
        };
        let upstream_result = if let Some(deadline) = headers_deadline {
            // Selection and dispatch bookkeeping may have consumed the last
            // budget. Do not poll the send future after an already expired limit.
            if deadline <= tokio::time::Instant::now() {
                drop(send);
                Err(AuthorizedRequestError::HeadersTimeout)
            } else {
                tokio::time::timeout_at(deadline, send)
                    .await
                    .map_err(|_| AuthorizedRequestError::HeadersTimeout)
                    .and_then(|result| result)
            }
        } else {
            match self
                .is_basis_points_account(candidate_id)
                .then_some(())
                .filter(|_| !budget.is_some_and(|budget| budget.is_image_generation()))
                .and_then(|_| crate::transport::basis_points_progress_timeout())
            {
                Some(timeout) => tokio::time::timeout(timeout, send)
                    .await
                    .map_err(|_| AuthorizedRequestError::ProgressTimeout)
                    .and_then(|result| result),
                None => send.await,
            }
        };
        let http3_unavailable = upstream_result.as_ref().map_or(true, |response| {
            matches!(response.status().as_u16(), 421 | 505)
        });
        if using_http3 && http3_unavailable {
            self.http3.failed(candidate_id, &url);
        }
        if !using_http3
            && let (Some(pool), Err(AuthorizedRequestError::Transport(error))) =
                (&http_pool, &upstream_result)
        {
            pool.observe_error(error);
        }
        let mut upstream_response = upstream_result?;
        if !using_http3 && let Some(pool) = http_pool {
            upstream_response = pool.observe_response(upstream_response);
        }
        let send_to_headers_ms = send_started.map(|start| start.elapsed().as_millis() as u64);
        if let Some(cookies) = cookies {
            cookies.observe(&url, upstream_response.headers());
        }
        if let Some(mut payload_diagnostics) = payload_diagnostics {
            payload_diagnostics.plain_retry_bytes = plain_retry_bytes;
            payload_diagnostics.http_send_to_headers_ms = send_to_headers_ms;
            upstream_response
                .extensions_mut()
                .insert(payload_diagnostics);
        }
        if let Some(fallback) = socket_fallback {
            upstream_response.extensions_mut().insert(fallback);
        }
        if let Some(tools) = restored_catalog {
            upstream_response.extensions_mut().insert(tools);
        }
        self.observe_turn_state(upstream_response.headers(), scope, prepared);
        if upstream_response.status().is_success() {
            self.observe_codex_models_etag(
                candidate_id,
                &url,
                upstream_response.headers(),
                prepared,
            );
        }
        Ok(upstream_response)
    }
}

mod prepared;
use prepared::apply_prepared_authorization;

enum ResponseDecoder {
    Rpc(crate::providers::partner::rpc::Decoder),
    Claude(crate::providers::claude::mcp::AliasDecoder),
    GoogleUltra(crate::providers::partner::google_ultra_replay::ReplayDecoder),
}

impl ResponseDecoder {
    fn response(self, response: reqwest::Response) -> reqwest::Response {
        match self {
            Self::Rpc(decoder) => decoder.response(response),
            Self::Claude(decoder) => decoder.response(response),
            Self::GoogleUltra(decoder) => decoder.response(response),
        }
    }
}

fn endpoint_observes_codex_quota(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    !["/images/generations", "/images/edits"]
        .iter()
        .any(|endpoint| path.ends_with(endpoint))
}

#[cfg(test)]
mod quota_scope_tests {
    use super::endpoint_observes_codex_quota;

    #[test]
    fn image_response_headers_do_not_update_the_codex_quota_ledger() {
        for path in [
            "/backend-api/codex/images/generations",
            "/backend-api/codex/images/edits",
            "/v1/images/generations",
            "/v1/images/edits/",
        ] {
            assert!(!endpoint_observes_codex_quota(path), "{path}");
        }
        for path in [
            "/backend-api/codex/responses",
            "/v1/responses",
            "/v1/chat/completions",
        ] {
            assert!(endpoint_observes_codex_quota(path), "{path}");
        }
    }
}
