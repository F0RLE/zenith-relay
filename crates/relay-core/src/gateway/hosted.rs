//! In-process execution of an admitted native or explicitly converted text request.
//! The host owns claims and recovery. This entry is not mounted on the LAN router.

mod bridge;
mod gemini_continuation;
mod interaction;
mod issues;
mod meter;
mod native;
mod observation;
mod request;
mod stream;
pub use crate::protocol::error_payload::{gemini_error, messages_http_error};
pub use crate::transport::HostedTransport;
pub use bridge::{
    HostedConversionCommit, HostedConversionHistory, HostedConversionTarget, hosted_conversion_wire,
};
pub use gemini_continuation::{HostedGeminiContinuation, HostedGeminiToken};
pub use issues::HostedServiceIssue;
pub use meter::{HostedUsage, response_usage};
pub use native::hosted_has_text;
pub use observation::{HostedDialogObservation, HostedSendObservation};
pub use request::{
    HostedMessageThread, HostedRequestError, HostedResponsesHistory, HostedResponsesPrefix,
    HostedResponsesReplay, HostedSocketRejection, HostedSocketTurn, HostedTextRequest,
    HostedTokenCount, MESSAGES_DEFAULT_VERSION, MESSAGES_THREAD_BETA, MESSAGES_VERSION,
    hosted_gemini_cache_input, hosted_gemini_cache_name, hosted_operation_key, hosted_probe_body,
    hosted_text_path, hosted_token_count_model, hosted_token_count_reply, hosted_token_count_url,
};
pub use stream::{
    HostedGeneration, HostedResponsesConnection, HostedStreamFrame, HostedStreamObservation,
    HostedTerminalKind, HostedTextStream,
};

pub const HOSTED_WEBSOCKET_COMPRESSION_THRESHOLD: usize =
    super::websocket::transport::HOSTED_COMPRESSION_THRESHOLD;

use crate::protocol::{completion::ResponseCompletion, message_threads};
use crate::runtime::{
    AdmissionRoute, AuthorizationDispatch, AuthorizationIdentityPolicy, AuthorizedRequestError,
    CandidateLease, ExecutorRoute,
};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::sources::TextCacheContract;
use crate::{GatewayRuntime, ProviderSource, WireApi, is_hosted_bare_model_id};
use axum::http::{Method, Request};
use futures_util::future::BoxFuture;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

pub const HOSTED_TEXT_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPLY_BYTES: usize = 1024 * 1024;
const HTTP_BUDGET: Duration = Duration::from_secs(30);

/// Apply the Hosted wire version without changing route credentials.
pub fn apply_hosted_text_headers(wire: WireApi, headers: &mut HeaderMap) {
    if wire == WireApi::Messages {
        headers.insert(
            "anthropic-version",
            HeaderValue::from_static(MESSAGES_VERSION),
        );
    }
}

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
    /// Exact supplier replacement generation, not the key policy or tariff.
    /// Probes without an admitted credential must leave this absent.
    pub provider_revision: Option<u64>,
    pub authority_revision: u64,
    pub tariff_revision: u64,
    pub bound_micro_usd: i64,
    pub body_binding: HostedBodyBinding,
    pub max_input_bytes: usize,
    pub max_output_tokens: u32,
    /// An admitted, route-bound provider cache; the signed request contains Relay's ID.
    pub gemini_cache: Option<String>,
}

/// In-process binding of the admitted bytes and optional client-scoped dialog.
/// The latter is not an upstream header or proof of continuation ownership.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct HostedBodyBinding {
    body: [u8; 32],
    dialog: Option<[u8; 32]>,
}

impl HostedBodyBinding {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
        Self {
            body: digest.as_ref().try_into().expect("SHA-256"),
            dialog: None,
        }
    }

    pub(crate) fn dialog_id(&self) -> Option<String> {
        self.dialog.map(hex::encode)
    }

    /// Only a keyed commitment may cross the host's durable dispatch boundary.
    pub fn commitment(&self, key: &ring::hmac::Key) -> ring::hmac::Tag {
        let Some(dialog) = self.dialog else {
            return ring::hmac::sign(key, &self.body);
        };
        let mut mac = ring::hmac::Context::with_key(key);
        mac.update(b"hosted-text-dialog-v1\0");
        mac.update(&self.body);
        mac.update(&dialog);
        mac.sign()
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

    /// Skip the extra payload scan when this attempt has no observation owner.
    fn observes_sends(&self) -> bool {
        false
    }

    /// Diagnostic hook at the physical write boundary. A write is neither
    /// proof of delivery nor a separate permission to charge for generation.
    fn observe_send(&self, _send: HostedSendObservation) {}
}

pub(crate) struct SendFence<'a> {
    pub(crate) attempt: &'a HostedAttempt,
    pub(crate) transport: Option<&'a dyn HostedTransport>,
    pub(crate) authority: &'a dyn HostedDispatchAuthority,
    pub(crate) replayed: bool,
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
    /// A typed cause supplements the observed status without replacing it.
    ServiceStatus {
        status: u16,
        issue: HostedServiceIssue,
    },
    /// A documented Messages rejection before model execution.
    MessageThreadRejected {
        status: u16,
        code: &'static str,
    },
    /// The recorded Gemini route cannot claim this continuation.
    GeminiContinuationUnavailable,
    /// No committed native tool turn on the authorized conversion route.
    ResponseContinuationUnavailable,
    /// Explicit provider wait in milliseconds, not execution evidence.
    Cooldown(u64),
    /// Confirmed HTTP 429 with a structured quota discriminator.
    ProviderLimit {
        issue: HostedServiceIssue,
        retry_ms: Option<u64>,
    },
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
    ServiceIssue(HostedServiceIssue),
    ResponseLimit,
    InvalidResponse,
}

impl HostedUnknown {
    fn read_error(error: reqwest::Error) -> Self {
        let mut cause: &(dyn std::error::Error + 'static) = &error;
        for _ in 0..8 {
            if cause.is::<crate::transport::InvalidAdapterResponse>() {
                return Self::InvalidResponse;
            }
            if cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
            {
                return Self::ReadTimeout;
            }
            let Some(inner) = cause.source() else { break };
            cause = inner;
        }
        Self::ReadInterrupted
    }
}

/// One transport and local capacity gate for a qualified static source route.
pub struct HostedTextRuntime {
    core: GatewayRuntime,
    client: reqwest::Client,
    transport: Option<Arc<dyn HostedTransport>>,
    wire: WireApi,
    client_wire: WireApi,
    endpoint: String,
    ultra: bool,
    history: Option<HostedConversionHistory>,
}

pub struct HostedTextReply {
    pub body: Value,
    pub conversion_commit: Option<Box<HostedConversionCommit>>,
    pub kind: HostedTerminalKind,
    pub usage: HostedUsage,
    /// Aggregate-only observation; never part of the client body or meter.
    pub reported_rate_zero: Option<bool>,
    pub reported_windows: HostedUsageWindows,
}

/// Only the presence of each window can leave the executor, never the
/// supplier's utilization or reset times.
#[derive(Clone, Copy, Default)]
pub struct HostedUsageWindows {
    pub five_hour: bool,
    pub seven_day: bool,
}

impl HostedTextReply {
    pub fn message_thread_id(&self, model: &str) -> Option<&str> {
        (self.body["model"] == model)
            .then(|| message_threads::response_id(&self.body))
            .flatten()
    }

    pub fn gemini_continuation_token(&self, wire: WireApi) -> Option<HostedGeminiToken> {
        if wire == WireApi::GeminiInteractions {
            return HostedGeminiToken::interaction(&self.body);
        }
        (wire == WireApi::Gemini && self.kind == HostedTerminalKind::Incomplete).then_some(())?;
        HostedGeminiToken::from_response(&self.body)
    }
}

#[derive(Clone, Copy, Default)]
struct ChatUsage {
    include_in_stream: bool,
    kimi: bool,
}

struct Reply {
    response: reqwest::Response,
    reported_rate_zero: Option<bool>,
    reported_windows: HostedUsageWindows,
    lease: CandidateLease,
    message_thread: bool,
    interaction: Option<Box<interaction::Stored>>,
    gemini_can_stop_empty: bool,
    chat_usage: ChatUsage,
    conversion: Option<bridge::Prepared>,
}

impl HostedTextRuntime {
    /// The host supplies the same restricted transport used to qualify the source.
    pub fn new(source: ProviderSource, client: reqwest::Client) -> crate::Result<Self> {
        let wire = source.wire_api;
        Self::for_client(source, client, wire)
    }

    /// Only the host's qualified inventory may choose the client protocol.
    /// Native callers never opt into conversion by submitting another path.
    pub fn for_client(
        source: ProviderSource,
        client: reqwest::Client,
        client_wire: WireApi,
    ) -> crate::Result<Self> {
        let wire = source.wire_api;
        if !bridge::allowed(&source, client_wire)
            || source.models.len() != 1
            || hosted_text_path(wire, &source.models[0], false).is_none()
            || (wire == WireApi::Messages
                && !is_hosted_bare_model_id(&source.models[0])
                && !(crate::providers::keys::router_messages(&source.base_url)
                    && crate::is_hosted_model_id(&source.models[0])))
        {
            return Err(crate::Error::Validation(
                "expected one native Hosted text model".into(),
            ));
        }
        Ok(Self {
            endpoint: source.base_url.clone(),
            ultra: bridge::ultra_grant(&source),
            history: None,
            core: GatewayRuntime::hosted_text_source(source)?,
            client,
            transport: None,
            wire,
            client_wire,
        })
    }

    pub fn with_transport(mut self, transport: Arc<dyn HostedTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    pub fn with_conversion_history(mut self, history: &HostedConversionHistory) -> Self {
        self.history = Some(history.clone());
        self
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
            reported_rate_zero,
            reported_windows,
            lease,
            gemini_can_stop_empty,
            interaction,
            chat_usage,
            conversion,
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
        // A structured error inside HTTP 200 explains the failure, but is not
        // an HTTP rejection or permission to resend the request.
        let invalid_reply = || {
            if (value["error"].is_object() || value["type"] == "error")
                && let Some(issue) = HostedServiceIssue::from_event(&value)
            {
                return OutcomeUnknown(HostedUnknown::ServiceIssue(issue));
            }
            invalid
        };
        if self.wire == WireApi::Responses {
            super::response::validate_upstream_response(&value, &bytes, Some(&attempt.model_id))
                .map_err(|_| invalid_reply())?;
            if value.get("model").and_then(Value::as_str) != Some(&attempt.model_id) {
                return Err(invalid);
            }
        } else if let Some(prepared) = &conversion
            && self.wire == WireApi::Gemini
        {
            native::gemini_reply(&value, Some((&attempt.model_id, prepared.function_tools)))
                .ok_or_else(invalid_reply)?;
        } else {
            native::validate_reply(
                self.wire,
                &value,
                conversion.as_ref().is_some_and(|p| p.function_tools)
                    || interaction.as_ref().is_some_and(|p| p.tools()),
            )
            .ok_or_else(invalid_reply)?;
            let resource = if self.wire == WireApi::GeminiInteractions {
                crate::protocol::interactions::resource(&value)
            } else {
                &value
            };
            if conversion.is_some() && resource["model"] != attempt.model_id {
                return Err(invalid);
            }
            if let Some(contract) = interaction {
                contract.check(resource).ok_or(invalid)?;
            }
        }
        let usage = match self.wire {
            WireApi::Responses => response_usage(&value),
            WireApi::Messages => meter::messages_usage(&value["usage"]).unwrap_or_default(),
            WireApi::Gemini => native::gemini_usage(&value["usageMetadata"]),
            WireApi::ChatCompletions => HostedUsage::without_writes(
                native::chat_counts(&value["usage"], chat_usage.kimi).unwrap_or_default(),
            ),
            WireApi::GeminiInteractions => {
                let usage = &crate::protocol::interactions::resource(&value)["usage"];
                HostedUsage::without_writes(native::interaction_counts(usage).unwrap_or_default())
            }
        };
        let completion = if attempt.max_output_tokens == 0 {
            native::prewarm_completion(self.wire, &value, usage)
        } else if self.wire == WireApi::Gemini {
            ResponseCompletion::for_gemini(&value, gemini_can_stop_empty)
        } else {
            ResponseCompletion::for_protocol(self.wire, &value)
        };
        let kind = match completion {
            ResponseCompletion::Completed => HostedTerminalKind::Completed,
            ResponseCompletion::Incomplete => HostedTerminalKind::Incomplete,
            ResponseCompletion::Invalid => return Err(invalid_reply()),
        };
        let (body, conversion_commit) = match conversion {
            Some(request) => bridge::translate(request, &value, attempt).ok_or(invalid)?,
            None => (value, None),
        };
        if kind == HostedTerminalKind::Completed {
            lease.settle_rotation_success_with_latency(super::now_ms(), None);
        }
        Ok(HostedTextReply {
            body,
            conversion_commit: conversion_commit.filter(|_| kind == HostedTerminalKind::Completed),
            kind,
            usage,
            reported_rate_zero,
            reported_windows,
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
        if attempt.wire_api != self.client_wire {
            return Err(InvalidRequest);
        }
        let text = text_body(attempt, incoming, stream_deadline.is_some()).ok_or(InvalidRequest)?;
        let message_thread = text.message_thread().is_some();
        let needs_claude = self.wire == WireApi::Messages && !text.http_features().is_empty();
        let claude = text.claude;
        let gemini_can_stop_empty = text.gemini_can_stop_empty;
        let chat_include_usage = self.client_wire != self.wire || text.chat_include_usage();
        let interaction = if text.stored_interaction() {
            if !self.ultra || self.client_wire != self.wire || attempt.body_binding.dialog.is_none()
            {
                return Err(InvalidRequest);
            }
            Some(Box::new(
                interaction::Stored::new(&text).ok_or(InvalidRequest)?,
            ))
        } else {
            None
        };
        let replay = self.ultra && interaction.is_none() && !text.http_features().is_empty();
        let tool_history = text.tool_history;
        let (body, conversion) = if self.client_wire == self.wire && !replay {
            // Chat and Gemini functions have evidence only on
            // converted routes, never on their native Hosted text paths.
            if matches!(
                self.wire,
                WireApi::ChatCompletions | WireApi::Gemini | WireApi::GeminiInteractions
            ) && !text.http_features().is_empty()
                && interaction.is_none()
            {
                return Err(InvalidRequest);
            }
            let body = text
                .into_supplier_body(attempt.gemini_cache.as_deref(), attempt.max_input_bytes)
                .ok_or(InvalidRequest)?;
            (body, None)
        } else {
            let (body, request) =
                bridge::prepare(&text, attempt, self).ok_or(if text.tool_history {
                    HostedExecutionError::ResponseContinuationUnavailable
                } else {
                    InvalidRequest
                })?;
            (body, Some(request))
        };
        let (route, lease, budget) = self
            .reserve_route(attempt, body.len(), stream_deadline.is_some())
            .await?;
        let mut upstream_headers = route.upstream_headers.clone();
        apply_hosted_text_headers(self.wire, &mut upstream_headers);
        if crate::providers::claude::is_messages_endpoint(&route.upstream_url) {
            claude.apply(&mut upstream_headers);
            if stream_deadline.is_some() {
                upstream_headers.insert(
                    reqwest::header::ACCEPT,
                    HeaderValue::from_static("text/event-stream"),
                );
            }
        } else if needs_claude {
            return Err(InvalidRequest);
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
            crate::SourceAdapter::between(self.client_wire, self.wire).ok_or(InvalidRequest)?,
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
                transport: self.transport.as_deref(),
                authority,
                replayed: conversion.is_some() && tool_history,
                confirmed: &confirmed,
            },
        );
        let response = timeout_at(now + remaining.min(HTTP_BUDGET), send)
            .await
            .map_err(|_| OutcomeUnknown(HostedUnknown::SendUnconfirmed))?
            .map_err(|error| match error {
                AuthorizedRequestError::HostedClaim(reason) => HostedExecutionError::Claim(reason),
                AuthorizedRequestError::UnsupportedPartnerRequest => InvalidRequest,
                _ if !confirmed.load(Ordering::Relaxed)
                    && error.execution_certainty()
                        == crate::RotationExecutionCertainty::NotSent =>
                {
                    Unavailable
                }
                _ => OutcomeUnknown(HostedUnknown::SendUnconfirmed),
            })?;
        let status = response.status();
        if matches!(status.as_u16(), 429 | 500) {
            return Err(HostedExecutionError::read_service_error(response).await);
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
        let limits = crate::quota::ResponseRateLimits::read(
            &route.upstream_url,
            response.headers(),
            super::now_ms(),
        );
        Ok(Reply {
            response,
            reported_rate_zero: limits.as_ref().and_then(|v| v.counter_zero()),
            reported_windows: HostedUsageWindows {
                five_hour: limits.as_ref().is_some_and(|v| v.five_hour.is_some()),
                seven_day: limits.as_ref().is_some_and(|v| v.seven_day.is_some()),
            },
            lease,
            conversion,
            message_thread,
            interaction,
            gemini_can_stop_empty,
            chat_usage: ChatUsage {
                include_in_stream: chat_include_usage,
                kimi: self.wire == WireApi::ChatCompletions
                    && TextCacheContract::for_endpoint(&route.upstream_url)
                        == Some(TextCacheContract::KimiCode),
            },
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
            .select_and_reserve_route(
                AdmissionRoute::text(&key, &attempt.model_id, &[self.wire], &HashSet::new(), None),
                None,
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
        && HostedBodyBinding::from_bytes(bytes).body == attempt.body_binding.body
        && (attempt.body_binding.dialog.is_none()
            || matches!(
                attempt.wire_api,
                WireApi::Gemini | WireApi::GeminiInteractions
            )
            || parsed.supports_http_conversion())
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
