use super::{HostedExecutionError, HostedUnknown};
use crate::error_codes::{self, ProviderLimit};
use crate::gateway::errors::{
    UpstreamEvent, event_service_category, google_retry_ms, limit_category, read_error_body,
};
use serde_json::Value;
use std::time::SystemTime;

/// Bounded public observation, independent of dispatch, usage and settlement.
/// Never include a supplier's credentials, account scope, balance or message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedServiceIssue {
    Access,
    Billing,
    Busy,
    Timeout,
    Limit,
    Quota,
    Daily,
    Budget,
}

impl HostedServiceIssue {
    pub fn from_status(status: u16) -> Option<Self> {
        match status {
            401 | 403 => Some(Self::Access),
            402 => Some(Self::Billing),
            408 | 504 => Some(Self::Timeout),
            429 => Some(Self::Limit),
            529 => Some(Self::Busy),
            _ => None,
        }
    }

    fn from_limit(value: &Value) -> Option<Self> {
        match limit_category(value)? {
            error_codes::UPSTREAM_RATE_LIMITED | error_codes::UPSTREAM_TURN_RATE_LIMITED => {
                Some(Self::Limit)
            }
            error_codes::UPSTREAM_OVERLOADED | error_codes::UPSTREAM_MODEL_CAPACITY => {
                Some(Self::Busy)
            }
            error_codes::UPSTREAM_QUOTA_EXHAUSTED => Some(Self::Quota),
            error_codes::UPSTREAM_INSUFFICIENT_BALANCE => Some(Self::Billing),
            category => match ProviderLimit::for_category(category)? {
                ProviderLimit::Daily => Some(Self::Daily),
                ProviderLimit::Quota | ProviderLimit::Usage => Some(Self::Quota),
                _ => Some(Self::Budget),
            },
        }
    }

    pub(super) fn from_event(value: &Value) -> Option<Self> {
        match UpstreamEvent::new(value)
            .embedded_status()
            .filter(|status| !status.is_success())
        {
            Some(status) if status.as_u16() == 500 => Self::reported_timeout(value),
            Some(status) if status.as_u16() != 429 => Self::from_status(status.as_u16()),
            Some(_) => Self::from_limit(value).or(Some(Self::Limit)),
            None => match event_service_category(value) {
                Some(
                    error_codes::UPSTREAM_BILLING_ERROR
                    | error_codes::UPSTREAM_INSUFFICIENT_BALANCE,
                ) => Some(Self::Billing),
                Some(
                    error_codes::UPSTREAM_GATEWAY_TIMEOUT | error_codes::UPSTREAM_REQUEST_TIMEOUT,
                ) => Some(Self::Timeout),
                Some(_) => None,
                None => Self::from_limit(value),
            },
        }
    }

    fn reported_timeout(value: &Value) -> Option<Self> {
        (event_service_category(value) == Some(error_codes::UPSTREAM_GATEWAY_TIMEOUT))
            .then_some(Self::Timeout)
    }
}

impl HostedExecutionError {
    pub async fn read_service_error(reply: reqwest::Response) -> Self {
        let status = reply.status().as_u16();
        if status != 500 {
            return Self::read_limit(reply).await;
        }
        match read_error_body(reply)
            .await
            .as_ref()
            .and_then(HostedServiceIssue::reported_timeout)
        {
            Some(issue) => Self::ServiceStatus { status, issue },
            None => Self::UpstreamStatus(status),
        }
    }

    /// Do not let a slow, oversized or malformed error body hide the HTTP
    /// refusal or its Retry-After. No text-based retry hints cross this boundary.
    pub async fn read_limit(reply: reqwest::Response) -> Self {
        let status = reply.status().as_u16();
        if status != 429 {
            return Self::UpstreamStatus(status);
        }
        let mut retry_ms = crate::transport::retry_after_ms(reply.headers(), SystemTime::now());
        if let Some(value) = read_error_body(reply).await {
            retry_ms = retry_ms.max(google_retry_ms(&value));
            // A temporary overload is not a hard quota refusal.
            if let Some(issue) = HostedServiceIssue::from_limit(&value)
                && !matches!(issue, HostedServiceIssue::Limit | HostedServiceIssue::Busy)
            {
                return Self::ProviderLimit { issue, retry_ms };
            }
        }
        retry_ms.map_or(Self::UpstreamStatus(429), Self::Cooldown)
    }

    pub fn service_issue(self) -> Option<HostedServiceIssue> {
        match self {
            Self::ServiceStatus { issue, .. }
            | Self::ProviderLimit { issue, .. }
            | Self::OutcomeUnknown(HostedUnknown::ServiceIssue(issue)) => Some(issue),
            Self::OutcomeUnknown(HostedUnknown::ReadTimeout) => Some(HostedServiceIssue::Timeout),
            Self::UpstreamStatus(status) => HostedServiceIssue::from_status(status),
            Self::Cooldown(_) => Some(HostedServiceIssue::Limit),
            _ => None,
        }
    }

    pub fn retry_ms(self) -> Option<u64> {
        match self {
            Self::Cooldown(delay) => Some(delay),
            Self::ProviderLimit { retry_ms, .. } => retry_ms,
            _ => None,
        }
    }
}
