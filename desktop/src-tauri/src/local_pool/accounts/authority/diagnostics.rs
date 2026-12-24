use zenith_relay_core::{
    accounts::{AccountAuthState, TokenRefreshFailure, TokenRefreshFailureKind, TokenRefreshStage},
    providers::chatgpt::{OAuthClientKind, connector::authority::RenewalAttempt},
    scheduler::refresh::http::{
        HttpAdmissionError, HttpConnectIssue, HttpSendError, HttpTransportPhase,
    },
};

pub(in crate::local_pool) fn record_auth_change(
    account_id: &str,
    client: Option<OAuthClientKind>,
    generation: u64,
    state: AccountAuthState,
) {
    let AccountAuthState::RequiresReauth(reason) = state else {
        return;
    };
    if !state.requires_fresh_login() {
        return;
    }
    let reason = serde_json::to_value(reason).unwrap_or_default();
    let client = serde_json::to_value(client).unwrap_or_default();
    crate::diagnostics::record_error(
        "account-reauthentication",
        reason.as_str(),
        "account renewal requires sign-in",
        &[
            ("account", crate::diagnostics::hash_identifier(account_id)),
            (
                "oauth_client_kind",
                client.as_str().unwrap_or("unknown").into(),
            ),
            ("generation", generation.to_string()),
        ],
    );
}

fn failure_origin(failure: &TokenRefreshFailure) -> &'static str {
    if failure.http_status == Some(407)
        || failure.connect_issue == Some(HttpConnectIssue::ProxyAuthRequired)
    {
        return "proxy_auth";
    }
    if failure.connect_issue == Some(HttpConnectIssue::ProxyTunnel) {
        return "proxy_tunnel";
    }
    if let Some(error) = failure.send_error {
        return match error {
            HttpSendError::Admission(_) => "admission",
            HttpSendError::Stale => "preflight",
            HttpSendError::Transport { phase, .. } => match phase {
                HttpTransportPhase::Build => "request_build",
                HttpTransportPhase::Connect => "connection",
                HttpTransportPhase::Exchange => "transport",
            },
        };
    }
    match failure.stage {
        Some(TokenRefreshStage::Recovery) => "checkpoint",
        Some(TokenRefreshStage::Preflight) if failure.code == "siwc_refresh_connect_failed" => {
            "connection"
        }
        Some(TokenRefreshStage::Preflight) => "preflight",
        Some(TokenRefreshStage::Transport) => "transport",
        Some(TokenRefreshStage::ResponseRead) => "response_read",
        Some(TokenRefreshStage::ResponseDecode) => "response_format",
        Some(TokenRefreshStage::ResponseStatus) => "provider_response",
        Some(TokenRefreshStage::IdentityVerification) => "verification",
        None => "unreported",
    }
}

fn send_timeout(error: Option<HttpSendError>) -> &'static str {
    match error {
        Some(HttpSendError::Admission(HttpAdmissionError::TimedOut))
        | Some(HttpSendError::Transport { timeout: true, .. }) => "true",
        Some(_) => "false",
        None => "unreported",
    }
}

pub(super) fn record_renewal_failure(
    account_id: &str,
    attempt: RenewalAttempt,
    failure: &TokenRefreshFailure,
) {
    if matches!(
        failure.code.as_str(),
        "credential_superseded" | "token_refresh_backoff"
    ) || (failure.kind == TokenRefreshFailureKind::Deferred
        && !crate::diagnostics::is_debug_enabled())
    {
        return;
    }
    let (operation, client) = match attempt.client_kind {
        OAuthClientKind::Siwc => ("siwc-token-renewal", "siwc"),
        OAuthClientKind::ExcelBps => ("bps-token-renewal", "excel_bps"),
        OAuthClientKind::Codex => ("codex-token-renewal", "codex"),
    };
    let route = match failure.configured_proxy {
        Some(true) => "configured_proxy",
        Some(false) => "direct",
        None => "unknown",
    };
    let connect_issue = match failure.connect_issue {
        Some(HttpConnectIssue::ProxyAuthRequired) => "proxy_auth",
        Some(HttpConnectIssue::ProxyTunnel) => "proxy_tunnel",
        Some(HttpConnectIssue::Refused) => "refused",
        Some(HttpConnectIssue::Reset) => "reset",
        Some(HttpConnectIssue::Unreachable) => "unreachable",
        None => "unreported",
    };
    let origin = failure_origin(failure);
    let details = [
        ("account", crate::diagnostics::hash_identifier(account_id)),
        ("oauth_client_kind", client.into()),
        ("loaded_generation", attempt.loaded_generation.to_string()),
        (
            "loaded_access_remaining_ms",
            attempt
                .loaded_access_remaining_ms
                .map_or_else(|| "unknown".into(), |ms| ms.to_string()),
        ),
        (
            "prior_refresh_failures",
            attempt.prior_refresh_failures.to_string(),
        ),
        ("lock_wait_ms", attempt.lock_wait.as_millis().to_string()),
        (
            "rotation_uncertain",
            (failure.kind == TokenRefreshFailureKind::RotationOutcomeUnknown).to_string(),
        ),
        ("elapsed_ms", attempt.elapsed.as_millis().to_string()),
        ("route", route.into()),
        ("connect_issue", connect_issue.into()),
        (
            "proxy_http_status",
            if origin == "proxy_auth" {
                "407"
            } else {
                "unreported"
            }
            .into(),
        ),
        ("send_timeout", send_timeout(failure.send_error).into()),
        ("code", failure.code.clone()),
        ("origin", origin.into()),
        (
            "http_status",
            failure
                .http_status
                .map_or_else(|| "unreported".into(), |status| status.to_string()),
        ),
        (
            "stage",
            failure
                .stage
                .map_or("unknown", |stage| stage.as_str())
                .into(),
        ),
        (
            "request_id",
            failure
                .request_id
                .clone()
                .unwrap_or_else(|| "unreported".into()),
        ),
        (
            "next_retry_at_ms",
            failure
                .retry_at_ms
                .map_or_else(|| "unreported".into(), |at| at.to_string()),
        ),
    ];
    if failure.code == "renewal_stopping" {
        crate::diagnostics::record_operation(operation, "exit_skipped", &details);
    } else if failure.kind == TokenRefreshFailureKind::Deferred {
        crate::diagnostics::record_operation(operation, "scheduled", &details);
    } else {
        crate::diagnostics::record_error(
            operation,
            Some(&failure.code),
            "OAuth token renewal could not finish",
            &details,
        );
    }
}

#[test]
fn a_connection_timeout_on_a_proxy_route_is_not_a_proxy_denial() {
    let mut failure = TokenRefreshFailure::before_send("transport");
    failure.configured_proxy = Some(true);
    failure.send_error = Some(HttpSendError::Transport {
        phase: HttpTransportPhase::Connect,
        timeout: true,
    });
    assert_eq!(failure_origin(&failure), "connection");
    assert_eq!(send_timeout(failure.send_error), "true");
    failure.connect_issue = Some(HttpConnectIssue::ProxyAuthRequired);
    assert_eq!(failure_origin(&failure), "proxy_auth");
    failure.connect_issue = Some(HttpConnectIssue::ProxyTunnel);
    assert_eq!(failure_origin(&failure), "proxy_tunnel");
    failure.connect_issue = None;
    failure.send_error = Some(HttpSendError::Admission(HttpAdmissionError::TimedOut));
    assert_eq!(failure_origin(&failure), "admission");
    assert_eq!(send_timeout(failure.send_error), "true");
    failure.send_error = None;
    failure.stage = Some(TokenRefreshStage::ResponseStatus);
    failure.http_status = Some(407);
    assert_eq!(failure_origin(&failure), "proxy_auth");
    assert_eq!(send_timeout(failure.send_error), "unreported");
    failure.http_status = Some(403);
    assert_eq!(failure_origin(&failure), "provider_response");
}

#[test]
fn recovery_is_not_evidence_of_provider_rejection_or_network_failure() {
    use TokenRefreshStage::{Preflight, Recovery, ResponseStatus, Transport};
    for (stage, code, origin) in [
        (Recovery, "siwc_rotation_outcome_unknown", "checkpoint"),
        (Transport, "transport", "transport"),
        (ResponseStatus, "invalid_grant", "provider_response"),
        (Preflight, "siwc_refresh_connect_failed", "connection"),
        (Preflight, "renewal_stopping", "preflight"),
    ] {
        let failure =
            TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, code).with_stage(stage);
        assert_eq!(failure_origin(&failure), origin);
    }
}
