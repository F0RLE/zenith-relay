mod agent_identity;
mod basis_points_headers;
mod codex_identity;
mod codex_release;
pub mod connector;
pub(crate) mod images;
mod models;
mod oauth;
mod passive_quota;
mod quota_subscription;
mod quota_usage;
mod runtime;
mod siwc;
mod siwc_registration;
pub(crate) use siwc::{
    SiwcToolTurn, prepare_siwc_request, sanitize_siwc_headers, validate_siwc_client_request,
    validate_siwc_tools,
};
pub use siwc_registration::{SIWC_ISSUER, SiwcRegistration, valid_siwc_client_id};
mod token_errors;

use crate::{Error, transport::collect_stream_limited};
use reqwest::header::{HeaderValue, InvalidHeaderValue};

pub use crate::providers::account_device_identity::AccountDeviceIdentity;
pub use agent_identity::{
    AgentIdentityCredential, AgentIdentityError, is_agent_identity_task_invalid_response,
};
pub use basis_points_headers::{
    BasisPointsCapturedHeaders, BasisPointsHeader, BasisPointsHeadersError, basis_points_headers,
};
pub use codex_identity::{
    CODEX_CLIENT_VERSION, CODEX_ORIGINATOR, CODEX_STABLE_FALLBACK_VERSION, CodexIdentityEnvelope,
    codex_user_agent_default, codex_user_agent_for_device, configure_codex_client_version,
    configured_codex_client_version, valid_codex_client_version,
};
pub use codex_release::{
    CODEX_RELEASE_REFRESH_INTERVAL, CODEX_RELEASES_API_URL, CodexRelease, CodexReleaseError,
    refresh_codex_client_release,
};
pub use models::{
    AccountModelsClient, AccountModelsDiscovery, BasisPointsCatalogDiagnostics,
    BasisPointsModelAccess, BasisPointsModelDiagnostic, BasisPointsModelOutcome,
    CODEX_MODELS_ENDPOINT, MAX_BASIS_POINTS_ACCESS_BYTES, ModelDiscoveryFailure,
    ModelDiscoveryFailureCode, basis_points_access_url, parse_basis_points_model_access,
    parse_basis_points_model_access_with_diagnostics,
};
pub(crate) use models::{BasisPointsModel, normalize_basis_points_reasoning_effort};
pub use oauth::{
    BASIS_POINTS_OAUTH_CLIENT_ID, BASIS_POINTS_OAUTH_REDIRECT_URI, CODEX_OAUTH_CLIENT_ID,
    OAuthClientKind, SIWC_BOOTSTRAP_CLIENT_ID, SIWC_RESOURCE,
};
pub use passive_quota::merge_codex_quota_headers;
pub use quota_subscription::{
    AccountCheckIdentityError, CODEX_ACCOUNTS_CHECK_ENDPOINT, CODEX_SUBSCRIPTIONS_ENDPOINT,
    CodexSubscriptionClient, CodexSubscriptionMetadata, CodexSubscriptionRead,
    SUBSCRIPTION_REFRESH_INTERVAL_MS, SubscriptionAuthorizationProbe, SubscriptionEndpointProbe,
    account_ids_from_check_response, merge_subscription_metadata, merge_subscription_metadata_at,
    parse_account_check_subscription, parse_subscription_timestamp_ms,
    parse_subscription_timestamp_text, probe_subscription_authorization, probe_subscription_proxy,
    resolve_account_check_account_id, subscription_refresh_due,
    unverified_chatgpt_account_id_hints,
};
pub use quota_usage::{
    CODEX_QUOTA_ENDPOINT, CodexQuotaClient, QuotaRefreshOutcome,
    is_agent_identity_task_invalid_failure, parse_codex_usage,
};
pub(crate) use runtime::AccountTransport;
pub use runtime::{RuntimeChatGptAccount, RuntimeChatGptAuth};
pub use siwc::SIWC_AGENT_NAME;
pub use token_errors::{token_refresh_failure_kind, token_refresh_provider_error_code};

pub const CODEX_MODELS_CLIENT_VERSION: &str = CODEX_CLIENT_VERSION;

/// One provider credit ledger can be observed through several OAuth clients.
/// Hash the account id so snapshots can group balances without exposing it.
pub fn credit_balance_key(provider_account_id: &str) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};

    let account_id = provider_account_id.trim().to_ascii_lowercase();
    if account_id.is_empty() {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"chatgpt-credit-balance\0");
    digest.update(account_id.as_bytes());
    Some(digest.finalize().into())
}

/// Official Responses endpoint used by the Excel/Basis Points route. It is a
/// fixed provider route; user supplied API sources never use it.
pub const BASIS_POINTS_RESPONSES_URL: &str = "https://bps.openai.com/basispoints/api/responses";

/// Pause the BPS connection when throttled without a provider retry deadline.
pub(crate) const BASIS_POINTS_RATE_LIMIT_COOLDOWN_MS: u64 = 5_000;

const MAX_ACCESS_TOKEN_BYTES: usize = 64 * 1024;

pub(super) fn valid_access_token(access_token: &str) -> bool {
    !access_token.is_empty()
        && access_token.len() <= MAX_ACCESS_TOKEN_BYTES
        && !access_token.bytes().any(|byte| byte.is_ascii_control())
}

/// Creates a sensitive bearer header without exposing the token in logs.
pub fn bearer_authorization(access_token: &str) -> Result<HeaderValue, InvalidHeaderValue> {
    let mut authorization = HeaderValue::from_str(&format!("Bearer {access_token}"))?;
    authorization.set_sensitive(true);
    Ok(authorization)
}

/// Keeps one trimmed account id. Later hints that differ only by case are the same id.
pub fn push_account_id_hint(hints: &mut Vec<String>, account_id_hint: String) {
    let account_id_hint = account_id_hint.trim();
    if !account_id_hint.is_empty()
        && !hints
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(account_id_hint))
    {
        hints.push(account_id_hint.to_string());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ResponseBodyError {
    Timeout,
    Transport,
    TooLarge,
}

pub(super) async fn collect_response_body(
    response: reqwest::Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, ResponseBodyError> {
    collect_stream_limited(response, limit)
        .await
        .map_err(|error| match error {
            Error::UpstreamBodyTooLarge => ResponseBodyError::TooLarge,
            Error::Upstream(error) if error.is_timeout() => ResponseBodyError::Timeout,
            _ => ResponseBodyError::Transport,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[tokio::test]
    async fn provider_body_read_distinguishes_timeout_from_transport_failure() {
        for (kind, expected) in [
            (io::ErrorKind::TimedOut, ResponseBodyError::Timeout),
            (io::ErrorKind::ConnectionReset, ResponseBodyError::Transport),
        ] {
            let body = reqwest::Body::wrap_stream(futures_util::stream::iter([
                Ok("partial"),
                Err(io::Error::from(kind)),
            ]));
            let response = axum::http::Response::new(body).into();
            assert_eq!(collect_response_body(response, 8).await, Err(expected));
        }
    }

    #[test]
    fn access_tokens_are_bounded_and_header_safe() {
        assert!(valid_access_token("token"));
        assert!(!valid_access_token(""));
        assert!(!valid_access_token("token\nvalue"));
        assert!(!valid_access_token(&"x".repeat(MAX_ACCESS_TOKEN_BYTES + 1)));
    }

    #[test]
    fn bearer_authorization_is_sensitive_and_rejects_invalid_header_values() {
        let authorization = bearer_authorization("synthetic-access-token").unwrap();
        assert_eq!(
            authorization.to_str().unwrap(),
            "Bearer synthetic-access-token"
        );
        assert!(authorization.is_sensitive());
        assert!(bearer_authorization("invalid\nvalue").is_err());
    }
}
