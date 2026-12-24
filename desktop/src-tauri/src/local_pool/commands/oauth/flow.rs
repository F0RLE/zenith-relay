use crate::local_pool::{
    accounts::{
        oauth::{OAuthError, OAuthErrorCode, validate_authorization_url},
        oauth_flow::{OAuthFlowError, OAuthFlowErrorCode, OAuthFlowStart},
        records::CODEX_SOURCE_ID,
    },
    error::{ErrorCode, ErrorDiagnostics, LocalPoolError, Result as LocalResult},
    state::DesktopState,
};

pub(super) fn validate_oauth_target(
    state: &DesktopState,
    account_id: Option<&str>,
) -> LocalResult<Option<String>> {
    let Some(account_id) = account_id
        .map(str::trim)
        .filter(|account_id_text| !account_id_text.is_empty())
    else {
        return Ok(None);
    };
    let store = state.store()?;
    let account = store.account(account_id).ok_or_else(|| {
        LocalPoolError::new(ErrorCode::NotFound, "OAuth target account was not found")
    })?;
    if account.recovery.is_some() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "OAuth target account requires local recovery before use",
        ));
    }
    if account.account.source_id != CODEX_SOURCE_ID {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "OAuth target account is not a ChatGPT account",
        ));
    }
    Ok(Some(account_id.to_string()))
}

pub(super) fn validated_authorization_url(start: &OAuthFlowStart) -> LocalResult<String> {
    validate_authorization_url(
        start.client_kind,
        &start.authorization_url,
        &start.redirect_uri,
    )
    .map(|url| url.to_string())
    .map_err(|_| unsafe_oauth_url())
}

pub(super) fn unsafe_oauth_url() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        "OAuth authorization URL failed validation",
    )
}

pub(super) fn flow_error(error: OAuthFlowError) -> LocalPoolError {
    let code = match error.code {
        OAuthFlowErrorCode::CallbackAlreadyReceived => ErrorCode::Conflict,
        OAuthFlowErrorCode::Expired | OAuthFlowErrorCode::SecretMissing => ErrorCode::NotFound,
        OAuthFlowErrorCode::AuthorizationDenied
        | OAuthFlowErrorCode::InvalidLoginId
        | OAuthFlowErrorCode::CallbackInvalid => ErrorCode::InvalidState,
        OAuthFlowErrorCode::CallbackPortUnavailable | OAuthFlowErrorCode::ListenerUnavailable => {
            ErrorCode::GatewayUnavailable
        }
        OAuthFlowErrorCode::SecretStoreUnavailable => ErrorCode::SecretStoreUnavailable,
        OAuthFlowErrorCode::CleanupIncomplete
        | OAuthFlowErrorCode::RecoveryRequired
        | OAuthFlowErrorCode::SnapshotIo
        | OAuthFlowErrorCode::UnsupportedSnapshotVersion => ErrorCode::RecoveryRequired,
    };
    LocalPoolError::new(code, error.message)
}

pub(super) fn oauth_error(error: OAuthError) -> LocalPoolError {
    let failure = LocalPoolError::invalid_state(&error);
    if error.code != OAuthErrorCode::TokenEndpointRejected || error.http_status.is_none() {
        return failure;
    }
    // Provider-controlled strings can contain secrets even in a code field.
    const KNOWN_REASONS: &[&str] = &[
        "invalid_grant",
        "invalid_client",
        "invalid_request",
        "invalid_scope",
        "unauthorized_client",
        "unsupported_grant_type",
        "access_denied",
        "unsupported_country_region_territory",
        "rate_limit_exceeded",
        "temporarily_unavailable",
        "server_error",
    ];
    let reason = error
        .provider_code
        .as_deref()
        .filter(|code| KNOWN_REASONS.contains(code))
        .unwrap_or("token_endpoint_rejected");
    failure.with_diagnostic(ErrorDiagnostics {
        reason: Some(reason.into()),
        status: error.http_status,
        retryable: Some(error.retryable),
        ..Default::default()
    })
}

#[test]
fn token_rejection_exposes_only_known_codes_and_http_status() {
    // SIWC also uses this code when validating a successful response.
    let invalid_response = oauth_error(OAuthError {
        code: OAuthErrorCode::TokenEndpointRejected,
        provider_code: None,
        http_status: None,
        retryable: true,
    });
    assert!(invalid_response.diagnostic.is_none());
    for (value, expected) in [
        ("invalid_grant", "invalid_grant"),
        ("private_provider_echo", "token_endpoint_rejected"),
    ] {
        let error = oauth_error(OAuthError {
            code: OAuthErrorCode::TokenEndpointRejected,
            provider_code: Some(value.into()),
            http_status: Some(400),
            retryable: false,
        });
        let dto =
            serde_json::to_value(crate::local_pool::error::CommandError::from(error)).unwrap();
        assert_eq!(dto["diagnostic"]["status"], 400);
        assert_eq!(dto["diagnostic"]["reason"], expected);
        assert!(!dto.to_string().contains("private_provider_echo"));
    }
}
