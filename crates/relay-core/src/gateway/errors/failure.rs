use super::*;
use crate::error_codes;
use crate::scheduler::rotation::{AttemptObservation, ExecutionObservation, HealthObservation};
use reqwest::header::HeaderMap;

mod response;

pub(in crate::gateway) use response::ResponsesToolRejection;
pub(super) use response::responses_call_id_is_missing_text;
pub(crate) use response::{
    ResponsesItemId, previous_response_not_found_value, prompt_cache_write_rejected,
    recoverable_response_affinity_miss, recoverable_response_model_switch,
    responses_tool_call_is_missing_output, zenith_gateway_invalid_request_value,
};

#[cfg(test)]
pub(super) use response::zenith_gateway_invalid_request;

impl AttemptFailure {
    pub(super) fn is_siwc_quota_refusal(&self) -> bool {
        self.category == error_codes::UPSTREAM_QUOTA_EXHAUSTED
            && self.status == StatusCode::TOO_MANY_REQUESTS
            && self.cooldown_hint.siwc_usage_limit
            && self.execution.is_pre_execution()
    }

    /// Explicit provider rejections and connection failures have different
    /// health effects from authentication, allowance and local preparation.
    pub(crate) fn settle_rotation_rejection(
        &self,
        runtime: &GatewayRuntime,
        lease: &crate::runtime::CandidateLease,
        cooldown: Option<CooldownRequest<'_>>,
        now_ms: u64,
    ) {
        if self.category == error_codes::UPSTREAM_RATE_LIMITED
            && self.execution.is_pre_execution()
            && runtime.is_basis_points_account(lease.candidate_id())
        {
            lease.limit_rate_limit_recovery(runtime.route_recovery_window_ms());
        }
        let siwc_refusal =
            self.is_siwc_quota_refusal() && runtime.is_siwc_account(lease.candidate_id());
        if siwc_refusal {
            lease.limit_siwc_quota_recovery(runtime.route_recovery_window_ms());
        }
        let proxy_failure = self.execution.is_pre_execution()
            && matches!(
                self.category,
                error_codes::UPSTREAM_TRANSPORT_CONNECT | error_codes::UPSTREAM_TRANSPORT_TIMEOUT
            )
            && runtime.account_uses_proxy(lease.candidate_id());
        let health = if proxy_failure
            || !lease.has_dispatched()
            || matches!(
                self.category,
                error_codes::ACCOUNT_REFRESH
                    | error_codes::ACCOUNT_ROTATION_RECOVERY_REQUIRED
                    | error_codes::ACCOUNT_CREDENTIAL_STORE_UNAVAILABLE
                    | error_codes::ACCOUNT_TOKEN_PERSISTENCE
                    | error_codes::ACCOUNT_AUTH
            ) {
            HealthObservation::LocalError
        } else if matches!(
            self.category,
            error_codes::UPSTREAM_SERVER_ERROR
                | error_codes::UPSTREAM_BAD_GATEWAY
                | error_codes::UPSTREAM_UNAVAILABLE
                | error_codes::UPSTREAM_GATEWAY_TIMEOUT
                | error_codes::UPSTREAM_OVERLOADED
                | error_codes::UPSTREAM_TRANSPORT_CONNECT
        ) {
            HealthObservation::CountableTransient {
                provider_not_before_ms: cooldown.map(|request| request.retry_at_ms).or_else(|| {
                    self.cooldown_hint
                        .retry_clock_for_account(true)
                        .map(|clock| clock.not_before_ms)
                }),
            }
        } else if self.execution.certainty
            == crate::scheduler::rotation::ExecutionCertainty::Unknown
        {
            HealthObservation::Unknown
        } else {
            HealthObservation::ClientError
        };
        let current = runtime.settle_rotation_failure(
            lease,
            AttemptObservation {
                execution: self.execution,
                health,
            },
            cooldown,
            self.cooldown_hint.shared_bucket,
            now_ms,
        );
        let native_refusal = runtime.route_recovery_enabled()
            && self.category == error_codes::UPSTREAM_QUOTA_EXHAUSTED
            && self.status == StatusCode::TOO_MANY_REQUESTS
            && self.cooldown_hint.chatgpt_subscription
            && !self.cooldown_hint.siwc_usage_limit
            && self.execution.is_pre_execution()
            && runtime.is_chatgpt_account(lease.candidate_id())
            && !runtime.is_siwc_account(lease.candidate_id());
        if current && (siwc_refusal || native_refusal) {
            lease.allow_quota_handoff();
        }
        if current && siwc_refusal {
            runtime.notify_siwc_quota_refusal(lease);
        }
        if proxy_failure {
            runtime.set_account_proxy_availability(lease.candidate_id(), false);
        }
        if current
            && runtime.route_recovery_enabled()
            && (!runtime.is_siwc_account(lease.candidate_id())
                || self.cooldown_hint.explicit_transient_rejection)
            && self.execution.is_pre_execution()
            && matches!(
                self.category,
                error_codes::UPSTREAM_RATE_LIMITED
                    | error_codes::UPSTREAM_OVERLOADED
                    | error_codes::UPSTREAM_MODEL_CAPACITY
            )
        {
            lease.prefer_transient_retry(
                !runtime.is_siwc_account(lease.candidate_id()),
                runtime.route_recovery_window_ms(),
            );
        }
    }

    pub(crate) fn authorized_request(error: AuthorizedRequestError) -> Self {
        match error {
            AuthorizedRequestError::Prepare(error) => Self::prepare(error),
            AuthorizedRequestError::Transport(error) => Self::transport(&error),
            #[cfg(all(feature = "desktop-transport", not(test)))]
            AuthorizedRequestError::TransportBoring { connect } => Self::transport_boring(connect),
            AuthorizedRequestError::NotReplayable => Self::upstream_response_body_failure(),
            AuthorizedRequestError::UnsupportedPartnerRequest => Self::invalid_request(),
            AuthorizedRequestError::DispatchBudgetExhausted
            | AuthorizedRequestError::HostedClaim(_) => Self::no_candidate(),
            AuthorizedRequestError::ModelAccess(failure) => {
                let rate_limited = failure.code
                    == crate::providers::chatgpt::ModelDiscoveryFailureCode::RateLimited;
                let observed = now_ms();
                Self {
                    execution: ExecutionObservation::not_sent(),
                    status: if rate_limited {
                        StatusCode::TOO_MANY_REQUESTS
                    } else {
                        StatusCode::BAD_GATEWAY
                    },
                    category: failure.code.management_code(),
                    message: if rate_limited {
                        "Basis Points access check is rate limited; retry after the cooldown"
                    } else {
                        "Basis Points model access could not be verified"
                    },
                    cooldown_hint: RateLimitBodyHint::from_clock(
                        failure.retry_after_ms.map(|delay| {
                            crate::scheduler::ProviderClock::new(
                                observed.saturating_add(delay),
                                None,
                            )
                        }),
                        rate_limited,
                    ),
                }
            }
            AuthorizedRequestError::ModelUnavailable => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::NOT_ACCEPTABLE,
                category: error_codes::UPSTREAM_MODEL_UNSUPPORTED,
                message: "Selected model is absent from this account's verified Basis Points catalog",
                cooldown_hint: Default::default(),
            },
            AuthorizedRequestError::ReasoningUnavailable => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::BAD_REQUEST,
                category: error_codes::ADAPTER_REASONING_UNSUPPORTED,
                message: "Basis Points access does not include this reasoning level",
                cooldown_hint: Default::default(),
            },
            AuthorizedRequestError::ProgressTimeout => {
                Self::stream(error_codes::STREAM_IDLE_TIMEOUT)
            }
            AuthorizedRequestError::WebsocketSend => Self {
                execution: ExecutionObservation::unknown(),
                status: StatusCode::BAD_GATEWAY,
                category: error_codes::UPSTREAM_TRANSPORT,
                message: "Upstream WebSocket transmission failed; execution may have started",
                cooldown_hint: Default::default(),
            },
            AuthorizedRequestError::WebsocketRequired { status, message } => Self {
                execution: ExecutionObservation::not_sent(),
                status,
                category: error_codes::SIWC_WEBSOCKET_REQUIRED,
                message,
                cooldown_hint: Default::default(),
            },
            AuthorizedRequestError::SendStartTimeout => Self {
                execution: ExecutionObservation::unknown(),
                status: StatusCode::GATEWAY_TIMEOUT,
                category: error_codes::HTTP_SEND_START_TIMEOUT,
                message: "HTTP/3 request transmission did not start within the connection deadline; execution may have started, so the request was not repeated",
                cooldown_hint: Default::default(),
            },
            AuthorizedRequestError::HeadersTimeout => Self {
                execution: ExecutionObservation::unknown(),
                status: StatusCode::GATEWAY_TIMEOUT,
                category: error_codes::HTTP_HEADERS_TIMEOUT,
                message: "The configured HTTP response-header deadline expired; execution may have started, so the request was not repeated",
                cooldown_hint: Default::default(),
            },
        }
    }

    #[cfg(all(feature = "desktop-transport", not(test)))]
    fn transport_boring(connect: bool) -> Self {
        Self {
            execution: if connect {
                ExecutionObservation::not_sent()
            } else {
                ExecutionObservation::unknown()
            },
            status: StatusCode::BAD_GATEWAY,
            category: if connect {
                error_codes::UPSTREAM_TRANSPORT_CONNECT
            } else {
                error_codes::UPSTREAM_TRANSPORT
            },
            message: if connect {
                "Relay could not connect to the source. Check the address, network and proxy."
            } else {
                "Communication with the source failed. Check the result and usage before resending."
            },
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    pub(crate) fn transport(error: &reqwest::Error) -> Self {
        let (category, message) = if error.is_timeout() {
            (
                error_codes::UPSTREAM_TRANSPORT_TIMEOUT,
                if error.is_connect() {
                    "The connection timed out before transmission. Check the source address and proxy."
                } else {
                    "The upstream request timed out. Execution may continue. Check the result and usage before resending."
                },
            )
        } else if error.is_connect() {
            (
                error_codes::UPSTREAM_TRANSPORT_CONNECT,
                "Relay could not connect to the source. Check the address, network and proxy.",
            )
        } else if error.is_body() {
            (
                error_codes::UPSTREAM_TRANSPORT_BODY,
                "The data transfer failed. Check the result and usage before resending.",
            )
        } else if error.is_request() {
            (
                error_codes::UPSTREAM_TRANSPORT_REQUEST,
                "The upstream request failed. Check the result and usage before resending.",
            )
        } else {
            (
                error_codes::UPSTREAM_TRANSPORT,
                "Communication with the source failed. Check the result and usage before resending.",
            )
        };
        Self {
            execution: if error.is_connect() {
                ExecutionObservation::not_sent()
            } else {
                ExecutionObservation::unknown()
            },
            status: StatusCode::BAD_GATEWAY,
            category,
            message,
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    pub(crate) fn upstream_response_body_failure() -> Self {
        Self {
            execution: ExecutionObservation::unknown(),
            status: StatusCode::BAD_GATEWAY,
            category: error_codes::UPSTREAM_ERROR,
            message: upstream_failure_message(error_codes::UPSTREAM_BODY),
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    pub(crate) fn invalid_request() -> Self {
        Self::rejected_request("request cannot be translated for an eligible source")
    }

    pub(crate) fn rejected_request(message: &'static str) -> Self {
        Self {
            execution: ExecutionObservation::not_sent(),
            status: StatusCode::BAD_REQUEST,
            category: error_codes::INVALID_REQUEST,
            message,
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    pub(crate) fn status_with_body(status: StatusCode, response_body: Option<&[u8]>) -> Self {
        Self::from_rejection(status, &RejectionBody::from_optional(response_body), None)
    }

    pub(in crate::gateway) fn from_rejection(
        status: StatusCode,
        body: &RejectionBody<'_>,
        headers: Option<&HeaderMap>,
    ) -> Self {
        let classification = classify_rejection(status, body, headers);
        let execution = if crate::gateway::response::has_generation_evidence_body(body) {
            ExecutionObservation::accepted()
        } else if body.ambiguous_json() {
            ExecutionObservation::unknown()
        } else {
            rejection_execution(status, classification.category)
        };
        let failure = Self {
            execution,
            status: canonical_upstream_status(status, classification.category),
            category: classification.category,
            message: classification.message,
            cooldown_hint: body.retry_hint(),
        };
        match headers {
            Some(headers) => failure.with_retry_headers(headers),
            None => failure.respect_retry_veto(),
        }
    }

    pub(crate) fn classified_with_hint(
        status: StatusCode,
        category: &'static str,
        cooldown_hint: RateLimitBodyHint,
    ) -> Self {
        Self {
            execution: rejection_execution(status, category),
            status: canonical_upstream_status(status, category),
            category,
            message: upstream_failure_message(category),
            cooldown_hint,
        }
        .respect_retry_veto()
    }

    pub(crate) fn with_retry_headers(mut self, headers: &HeaderMap) -> Self {
        self.cooldown_hint = self
            .cooldown_hint
            .with_retry_headers_at(headers, std::time::SystemTime::now());
        self.respect_retry_veto()
    }

    fn respect_retry_veto(mut self) -> Self {
        // Another Relay can report a limit even if the turn might have run.
        // A retry veto outweighs an otherwise transient admission code.
        if self.cooldown_hint.should_retry == Some(false)
            && self.execution.is_pre_execution()
            && matches!(
                self.category,
                error_codes::UPSTREAM_RATE_LIMITED
                    | error_codes::UPSTREAM_OVERLOADED
                    | error_codes::UPSTREAM_MODEL_CAPACITY
            )
        {
            self.execution = ExecutionObservation::unknown();
        }
        self
    }

    pub(in crate::gateway) fn with_rejection_veto(self, unproven: bool) -> Self {
        if !unproven {
            return self;
        }
        // An unproven authorization refusal cannot consume another attempt
        // or turn the current credential into a sign-in error.
        Self {
            execution: if self.execution.is_pre_execution() {
                ExecutionObservation::unknown()
            } else {
                self.execution
            },
            ..Self::stream(error_codes::UPSTREAM_BODY)
        }
    }

    pub(crate) fn downstream_retry_advice(&self) -> Option<bool> {
        if error_codes::is_billing_or_provider_limit(self.category) {
            Some(false)
        } else if self.execution.is_pre_execution() {
            self.cooldown_hint.should_retry
        } else {
            Some(false)
        }
    }

    pub(crate) fn stream(category: &'static str) -> Self {
        Self {
            execution: ExecutionObservation::unknown(),
            status: StatusCode::BAD_GATEWAY,
            category,
            message: match category {
                error_codes::UPSTREAM_BODY => upstream_failure_message(category),
                error_codes::STREAM_IDLE_TIMEOUT => {
                    "Basis Points response stopped making progress; the request was not repeated"
                }
                _ => upstream_failure_message(error_codes::UPSTREAM_STREAM),
            },
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    pub(crate) fn no_candidate() -> Self {
        Self {
            execution: ExecutionObservation::not_sent(),
            status: StatusCode::SERVICE_UNAVAILABLE,
            category: error_codes::NO_ELIGIBLE_SOURCE,
            message: "no eligible source is available for this model",
            cooldown_hint: RateLimitBodyHint::default(),
        }
    }

    /// A closed retry window is an upstream availability failure.
    /// An open window keeps the last rejection, or reports that nothing was eligible.
    pub(crate) fn after_exhausted_attempts(
        retry_window_expired: bool,
        last_failure: Option<Self>,
    ) -> Self {
        // An exhausted local recovery window must not discard a provider's
        // final payment/rate/availability refusal or its Retry-After evidence.
        if retry_window_expired
            && !last_failure.as_ref().is_some_and(|failure| {
                matches!(
                    failure.status,
                    StatusCode::PAYMENT_REQUIRED
                        | StatusCode::TOO_MANY_REQUESTS
                        | StatusCode::SERVICE_UNAVAILABLE
                )
            })
        {
            Self::classified_with_hint(
                StatusCode::SERVICE_UNAVAILABLE,
                error_codes::UPSTREAM_UNAVAILABLE,
                Default::default(),
            )
        } else {
            last_failure.unwrap_or_else(Self::no_candidate)
        }
    }

    pub(crate) fn prepare(error: ExecutorPrepareError) -> Self {
        match error {
            ExecutorPrepareError::RotationRecoveryRequired => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::SERVICE_UNAVAILABLE,
                category: error_codes::ACCOUNT_ROTATION_RECOVERY_REQUIRED,
                message: "account token rotation needs recovery; sign in again",
                cooldown_hint: RateLimitBodyHint::default(),
            },
            ExecutorPrepareError::CredentialStoreUnavailable => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::SERVICE_UNAVAILABLE,
                category: error_codes::ACCOUNT_CREDENTIAL_STORE_UNAVAILABLE,
                message: "account credential storage is temporarily unavailable",
                cooldown_hint: RateLimitBodyHint::default(),
            },
            ExecutorPrepareError::Authentication | ExecutorPrepareError::InvalidCredential => {
                Self {
                    execution: ExecutionObservation::not_sent(),
                    status: StatusCode::UNAUTHORIZED,
                    category: error_codes::ACCOUNT_AUTH,
                    message: "account authorization is unavailable",
                    cooldown_hint: RateLimitBodyHint::default(),
                }
            }
            ExecutorPrepareError::Persistence => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::SERVICE_UNAVAILABLE,
                category: error_codes::ACCOUNT_TOKEN_PERSISTENCE,
                message: "refreshed account authorization could not be persisted",
                cooldown_hint: RateLimitBodyHint::default(),
            },
            ExecutorPrepareError::Transient => Self {
                execution: ExecutionObservation::not_sent(),
                status: StatusCode::BAD_GATEWAY,
                category: error_codes::ACCOUNT_REFRESH,
                message: "account authorization refresh failed",
                cooldown_hint: RateLimitBodyHint::default(),
            },
        }
    }
}

/// HTTP status alone does not prove that a non-idempotent operation was
/// rejected before execution. Only admission failures can authorize replay;
/// an unclassified terminal event, timeout or generic 5xx remains uncertain.
fn rejection_execution(status: StatusCode, category: &str) -> ExecutionObservation {
    if matches!(
        category,
        error_codes::UPSTREAM_TERMINAL
            | error_codes::RELAY_OUTCOME_PENDING
            | error_codes::RELAY_UPSTREAM_FAILED
            // Linked billing can interrupt an already running turn, even for
            // a non-streaming 402. Only a specific admission refusal permits fallback.
            | error_codes::UPSTREAM_BILLING_ERROR
            | error_codes::UPSTREAM_REQUEST_TIMEOUT
            | error_codes::UPSTREAM_CONFLICT
            | error_codes::UPSTREAM_TRANSPORT
            | error_codes::UPSTREAM_TRANSPORT_TIMEOUT
            | error_codes::UPSTREAM_TRANSPORT_BODY
            | error_codes::UPSTREAM_TRANSPORT_REQUEST
            | error_codes::UPSTREAM_GATEWAY_TIMEOUT
    ) {
        return ExecutionObservation::unknown();
    }
    if status.is_client_error()
        || matches!(
            category,
            error_codes::UPSTREAM_OVERLOADED
                | error_codes::UPSTREAM_TRANSPORT_CONNECT
                | error_codes::UPSTREAM_USAGE_NOT_INCLUDED
                | error_codes::UPSTREAM_SIWC_NOT_ELIGIBLE
                | error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID
                | error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED
                | error_codes::UPSTREAM_MODEL_UNAVAILABLE
                | error_codes::UPSTREAM_MODEL_UNSUPPORTED
                | error_codes::UPSTREAM_MODEL_NOT_FOUND
                | error_codes::UPSTREAM_UNAUTHORIZED
                | error_codes::UPSTREAM_FORBIDDEN
                | error_codes::UPSTREAM_ACCOUNT_DISABLED
                | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED
                | error_codes::UPSTREAM_REGION_UNSUPPORTED
                | error_codes::UPSTREAM_REFRESH_TOKEN_REUSED
                | error_codes::UPSTREAM_MODEL_CAPACITY
                | error_codes::UPSTREAM_RATE_LIMITED
                | error_codes::UPSTREAM_TURN_RATE_LIMITED
                | error_codes::UPSTREAM_QUOTA_EXHAUSTED
                | error_codes::UPSTREAM_INSUFFICIENT_BALANCE
                | error_codes::UPSTREAM_WEBSOCKET_CONNECTION_LIMIT
                | error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND
                | error_codes::UPSTREAM_CANDIDATE_REJECTED
        )
    {
        ExecutionObservation::not_sent()
    } else {
        ExecutionObservation::unknown()
    }
}

mod retry;

pub(crate) use retry::retryable_failure;
#[cfg(test)]
pub(super) use retry::retryable_status;
