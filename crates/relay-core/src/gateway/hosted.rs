//! In-process execution of an admitted native text request.
//! The host owns claims and recovery. This entry is not mounted on the LAN router.

mod gemini_continuation;
mod meter;
mod native;
mod request;
mod stream;
pub use crate::protocol::error_payload::{gemini_error, messages_http_error};
pub use gemini_continuation::{HostedGeminiContinuation, HostedGeminiToken};
pub use meter::{HostedUsage, response_usage};
pub use native::hosted_has_text;
pub use request::{
    HostedMessageThread, HostedRequestError, HostedResponsesHistory, HostedResponsesPrefix,
    HostedResponsesReplay, HostedSocketRejection, HostedSocketTurn, HostedTextRequest,
    MESSAGES_THREAD_BETA, MESSAGES_VERSION, hosted_gemini_cache_input, hosted_gemini_cache_name,
    hosted_operation_key, hosted_probe_body, hosted_text_path, hosted_token_count_model,
    hosted_token_count_reply,
};
pub use stream::{
    HostedGeneration, HostedResponsesConnection, HostedStreamFrame, HostedStreamObservation,
    HostedTerminalKind, HostedTextStream, hosted_response_event,
};

pub const HOSTED_WEBSOCKET_COMPRESSION_THRESHOLD: usize =
    super::websocket::transport::HOSTED_COMPRESSION_THRESHOLD;

use crate::protocol::{completion::ResponseCompletion, message_threads};
use crate::runtime::{
    AuthorizationDispatch, AuthorizationIdentityPolicy, AuthorizedRequestError, CandidateLease,
    ExecutorRoute,
};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::{GatewayRuntime, ProviderSource, WireApi, is_hosted_bare_model_id};
use axum::http::{Method, Request};
use futures_util::future::BoxFuture;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};
use tokio::time::{Instant, timeout_at};

pub const HOSTED_TEXT_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPLY_BYTES: usize = 1024 * 1024;
const HTTP_BUDGET: Duration = Duration::from_secs(30);

/// Created by the trusted host after admission, not deserialized from HTTP.
/// The bound and tariff revision are inputs; this path never prices or debits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostedAttempt {
    pub workspace_id: String,
    pub key_id: String,
    pub request_id: String,
    pub attempt_id: String,
    pub source_id: String,
    pub model_id: String,
    pub wire_api: WireApi,
    pub authority_revision: u64,
    pub tariff_revision: u64,
    pub bound_micro_usd: i64,
    pub body_binding: HostedBodyBinding,
    pub max_input_bytes: usize,
    pub max_output_tokens: u32,
    /// An admitted, route-bound provider cache; the signed request contains Relay's ID.
    pub gemini_cache: Option<String>,
}

/// In-process check of the exact admitted bytes, not a persisted idempotency digest.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct HostedBodyBinding([u8; 32]);

impl HostedBodyBinding {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// Only a keyed commitment may cross the host's durable dispatch boundary.
    pub fn commitment(&self, key: &ring::hmac::Key) -> ring::hmac::Tag {
        ring::hmac::sign(key, &self.0)
    }
}

impl std::fmt::Debug for HostedBodyBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostedBodyBinding(<redacted>)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimError {
    Denied,
    /// The source is busy and no dispatch permit committed.
    Busy,
    AlreadyClaimed,
    /// The host may have committed. Recover this attempt instead of reissuing it.
    Unconfirmed,
}

pub trait HostedDispatchAuthority: Send + Sync {
    /// Atomically match the complete admission, current grant and unused attempt.
    /// Only the first successful claim may return Ok, never a replay or a lookup.
    fn claim<'a>(&'a self, attempt: &'a HostedAttempt) -> BoxFuture<'a, Result<(), ClaimError>>;
}

pub(crate) struct SendFence<'a> {
    pub(crate) attempt: &'a HostedAttempt,
    authority: &'a dyn HostedDispatchAuthority,
    confirmed: &'a AtomicBool,
}

impl SendFence<'_> {
    pub(crate) async fn claim(self) -> Result<(), ClaimError> {
        tokio::time::timeout(Duration::from_secs(5), self.authority.claim(self.attempt))
            .await
            .map_err(|_| ClaimError::Unconfirmed)??;
        self.confirmed.store(true, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedExecutionError {
    InvalidRequest,
    /// Known local rejection before a dispatch permit committed.
    Unavailable,
    Claim(ClaimError),
    /// A status is an observation, not permission to repeat the request.
    UpstreamStatus(u16),
    /// A documented Messages rejection before model execution.
    MessageThreadRejected {
        status: u16,
        code: &'static str,
    },
    /// The recorded Gemini route cannot claim this continuation.
    GeminiContinuationUnavailable,
    /// Explicit provider wait in milliseconds, not execution evidence.
    Cooldown(u64),
    OutcomeUnknown(HostedUnknown),
}

/// The local observation that stopped execution, not proof that upstream execution failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedUnknown {
    SendUnconfirmed,
    ReadInterrupted,
    ReadTimeout,
    MissingTerminal,
    SocketPreviousResponseMissing,
    SocketConnectionLimit,
    MessagesOverloaded,
    ResponseLimit,
    InvalidResponse,
}

impl HostedUnknown {
    fn read_error(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::ReadTimeout
        } else {
            Self::ReadInterrupted
        }
    }
}

/// One transport and local capacity gate for a qualified static source route.
pub struct HostedTextRuntime {
    core: GatewayRuntime,
    client: reqwest::Client,
    wire: WireApi,
}

pub struct HostedTextReply {
    pub body: Value,
    pub kind: HostedTerminalKind,
    pub usage: HostedUsage,
}

impl HostedTextReply {
    pub fn message_thread_id(&self, model: &str) -> Option<&str> {
        (self.body["model"] == model)
            .then(|| message_threads::response_id(&self.body))
            .flatten()
    }

    pub fn gemini_continuation_token(&self) -> Option<HostedGeminiToken> {
        (self.kind == HostedTerminalKind::Incomplete).then_some(())?;
        HostedGeminiToken::from_response(&self.body)
    }
}

struct Reply {
    response: reqwest::Response,
    lease: CandidateLease,
    message_thread: bool,
    gemini_can_stop_empty: bool,
}

impl HostedTextRuntime {
    /// The host supplies the same restricted transport used to qualify the source.
    pub fn new(source: ProviderSource, client: reqwest::Client) -> crate::Result<Self> {
        let wire = source.wire_api;
        if source.models.len() != 1
            || hosted_text_path(wire, &source.models[0], false).is_none()
            || (wire == WireApi::Messages && !is_hosted_bare_model_id(&source.models[0]))
        {
            return Err(crate::Error::Validation(
                "expected one native Hosted text model".into(),
            ));
        }
        Ok(Self {
            core: GatewayRuntime::hosted_text_source(source)?,
            client,
            wire,
        })
    }

    pub async fn execute(
        &self,
        attempt: &HostedAttempt,
        incoming: Request<&[u8]>,
        authority: &dyn HostedDispatchAuthority,
    ) -> Result<HostedTextReply, HostedExecutionError> {
        use HostedExecutionError::OutcomeUnknown;
        let invalid = OutcomeUnknown(HostedUnknown::InvalidResponse);
        let Reply {
            response,
            lease,
            gemini_can_stop_empty,
            ..
        } = self.send(attempt, incoming, authority, None).await?;
        // Hold the slot through the response body, not merely through its headers.
        let bytes = crate::transport::collect_limited(response, MAX_REPLY_BYTES)
            .await
            .map_err(|error| {
                OutcomeUnknown(match error {
                    crate::Error::Upstream(error) => HostedUnknown::read_error(error),
                    crate::Error::UpstreamBodyTooLarge => HostedUnknown::ResponseLimit,
                    _ => HostedUnknown::ReadInterrupted,
                })
            })?;
        let value = crate::strict_json::parse(std::str::from_utf8(&bytes).map_err(|_| invalid)?)
            .map_err(|_| invalid)?;
        if self.wire == WireApi::Responses {
            super::response::validate_upstream_response(&value, &bytes, Some(&attempt.model_id))
                .map_err(|_| invalid)?;
            if value.get("model").and_then(Value::as_str) != Some(&attempt.model_id) {
                return Err(invalid);
            }
        } else {
            native::validate_reply(self.wire, &value).ok_or(invalid)?;
        }
        let usage = match self.wire {
            WireApi::Responses => response_usage(&value),
            WireApi::Messages => meter::messages_usage(&value["usage"]).unwrap_or_default(),
            WireApi::Gemini => {
                HostedUsage::without_writes(native::gemini_usage(&value["usageMetadata"]))
            }
            _ => unreachable!(),
        };
        let completion = if attempt.max_output_tokens == 0 {
            native::prewarm_completion(self.wire, &value, usage)
        } else if self.wire == WireApi::Gemini {
            ResponseCompletion::for_gemini(&value, gemini_can_stop_empty)
        } else {
            ResponseCompletion::for_protocol(self.wire, &value)
        };
        let kind = match completion {
            ResponseCompletion::Completed => {
                lease.settle_rotation_success_with_latency(super::now_ms(), None);
                HostedTerminalKind::Completed
            }
            ResponseCompletion::Incomplete => HostedTerminalKind::Incomplete,
            ResponseCompletion::Invalid => return Err(invalid),
        };
        Ok(HostedTextReply {
            body: value,
            kind,
            usage,
        })
    }

    pub async fn start_stream(
        &self,
        attempt: &HostedAttempt,
        incoming: Request<&[u8]>,
        authority: &dyn HostedDispatchAuthority,
        deadline: Instant,
    ) -> Result<HostedTextStream, HostedExecutionError> {
        let reply = self
            .send(attempt, incoming, authority, Some(deadline))
            .await?;
        HostedTextStream::new(reply, self.wire, attempt.model_id.clone())
    }

    async fn send(
        &self,
        attempt: &HostedAttempt,
        incoming: Request<&[u8]>,
        authority: &dyn HostedDispatchAuthority,
        stream_deadline: Option<Instant>,
    ) -> Result<Reply, HostedExecutionError> {
        use HostedExecutionError::{InvalidRequest, OutcomeUnknown, Unavailable};
        if attempt.wire_api != self.wire {
            return Err(InvalidRequest);
        }
        let text = text_body(attempt, incoming, stream_deadline.is_some()).ok_or(InvalidRequest)?;
        let message_thread = text.message_thread().is_some();
        let gemini_can_stop_empty = text.gemini_can_stop_empty;
        let body = text
            .into_supplier_body(attempt.gemini_cache.as_deref(), attempt.max_input_bytes)
            .ok_or(InvalidRequest)?;
        let (route, lease, budget) = self
            .reserve_route(attempt, body.len(), stream_deadline.is_some())
            .await?;
        let mut upstream_headers = route.upstream_headers.clone();
        if self.wire == WireApi::Messages {
            upstream_headers.insert(
                "anthropic-version",
                reqwest::header::HeaderValue::from_static(MESSAGES_VERSION),
            );
        }
        let now = Instant::now();
        let remaining = stream_deadline.map_or(HTTP_BUDGET, |deadline| {
            deadline.saturating_duration_since(now)
        });
        if remaining.is_zero() {
            return Err(Unavailable);
        }
        let mut request = self
            .client
            .post(route.upstream_url.clone())
            .headers(upstream_headers)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(remaining)
            .body(body);
        if message_thread {
            request = request
                .query(&[("beta", "true")])
                .header("anthropic-beta", MESSAGES_THREAD_BETA);
        }
        let confirmed = AtomicBool::new(false);
        let send = self.core.send_hosted_text(
            &route,
            request,
            AuthorizationDispatch {
                client_version: None,
                identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
                turn_scope: None,
                budget: Some(&budget),
                lease: Some(&lease),
                usage_event: None,
            },
            SendFence {
                attempt,
                authority,
                confirmed: &confirmed,
            },
        );
        let response = timeout_at(now + remaining.min(HTTP_BUDGET), send)
            .await
            .map_err(|_| OutcomeUnknown(HostedUnknown::SendUnconfirmed))?
            .map_err(|error| match error {
                AuthorizedRequestError::HostedClaim(reason) => HostedExecutionError::Claim(reason),
                _ if !confirmed.load(Ordering::Relaxed)
                    && error.execution_certainty()
                        == crate::RotationExecutionCertainty::NotSent =>
                {
                    Unavailable
                }
                _ => OutcomeUnknown(HostedUnknown::SendUnconfirmed),
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS
            && let Some(delay) =
                crate::transport::retry_after_ms(response.headers(), SystemTime::now())
        {
            return Err(HostedExecutionError::Cooldown(delay));
        }
        if !status.is_success() {
            if message_thread
                && matches!(status.as_u16(), 400 | 404)
                && let Ok(body) = crate::transport::collect_limited(response, 8192).await
                && let Some(code) = message_threads::rejection_code(status.as_u16(), &body)
            {
                return Err(HostedExecutionError::MessageThreadRejected {
                    status: status.as_u16(),
                    code,
                });
            }
            return Err(HostedExecutionError::UpstreamStatus(status.as_u16()));
        }
        Ok(Reply {
            response,
            lease,
            message_thread,
            gemini_can_stop_empty,
        })
    }

    async fn reserve_route(
        &self,
        attempt: &HostedAttempt,
        input_bytes: usize,
        stream: bool,
    ) -> Result<(ExecutorRoute, CandidateLease, SharedRequestBudget), HostedExecutionError> {
        use HostedExecutionError::Unavailable;
        let key = self
            .core
            .hosted_source_scope(
                &attempt.workspace_id,
                &attempt.key_id,
                &attempt.source_id,
                &attempt.model_id,
                self.wire,
            )
            .ok_or(Unavailable)?;
        let budget = SharedRequestBudget::for_incoming_request(1);
        budget.retain_input_bytes(input_bytes);
        let (selected, lease) = self
            .core
            .select_and_reserve_with_budget(
                &key,
                &attempt.model_id,
                &[self.wire],
                &HashSet::new(),
                (None, None),
                super::now_ms(),
                &budget,
            )
            .await
            .ok_or(Unavailable)?;
        let route = self
            .core
            .executor_route(
                &selected.candidate_id,
                &attempt.model_id,
                &key.scope_snapshot(),
                &[self.wire],
                stream,
            )
            .filter(|route| {
                route.adapter == crate::SourceAdapter::Native
                    && route.account_id.is_none()
                    && route.source_id == attempt.source_id
                    && route.candidate_id == attempt.source_id
                    && route.source_model == attempt.model_id
            })
            .ok_or(Unavailable)?;
        Ok((route, lease, budget))
    }
}

fn text_body(
    attempt: &HostedAttempt,
    request: Request<&[u8]>,
    stream: bool,
) -> Option<HostedTextRequest> {
    if request.method() != Method::POST {
        return None;
    }
    let parsed = HostedTextRequest::parse(request.uri(), request.body())?;
    (bound_body(attempt, request.body(), &parsed) && parsed.stream == stream).then_some(parsed)
}

fn bound_body(attempt: &HostedAttempt, bytes: &[u8], parsed: &HostedTextRequest) -> bool {
    bytes.len() <= HOSTED_TEXT_BODY_BYTES
        && attempt.authority_revision > 0
        && attempt.tariff_revision > 0
        && attempt.bound_micro_usd >= 0
        && HostedBodyBinding::from_bytes(bytes) == attempt.body_binding
        && [
            &attempt.workspace_id,
            &attempt.key_id,
            &attempt.request_id,
            &attempt.attempt_id,
        ]
        .into_iter()
        .all(|id| crate::is_ascii_token(id, 128))
        && parsed.wire == attempt.wire_api
        && parsed.model == attempt.model_id
        && parsed.input_bytes <= attempt.max_input_bytes
        && parsed.max_output_tokens == attempt.max_output_tokens
}
