use super::{
    CodexOAuthClient, OAuthClientKind, OAuthFlowError, OAuthFlowErrorCode, PendingSnapshot,
    lifecycle::new_attempt,
};
use crate::providers::chatgpt::connector::oauth::CODEX_OAUTH_CALLBACK_PORTS;
use std::io::ErrorKind;
use tokio::net::TcpListener;

/// Reserve the callback before publishing the authorization URL. Excel's fixed
/// add-in redirect is handled by its native host, not a loopback listener.
pub async fn new_browser_attempt(
    oauth: &CodexOAuthClient,
    login_id: String,
    now_ms: u64,
    target: Option<&str>,
    notes: Option<&str>,
    proxy: Option<&str>,
) -> Result<(PendingSnapshot, Option<TcpListener>), OAuthFlowError> {
    let unavailable = || {
        OAuthFlowError::new(
            OAuthFlowErrorCode::ListenerUnavailable,
            "OAuth callback listener is unavailable",
        )
    };
    let listener = match oauth.kind() {
        OAuthClientKind::Codex => Some(bind_codex_callback(&CODEX_OAUTH_CALLBACK_PORTS).await?),
        OAuthClientKind::Siwc => Some(
            TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|_| unavailable())?,
        ),
        OAuthClientKind::ExcelBps => None,
    };
    let port = match &listener {
        Some(listener) => listener.local_addr().map_err(|_| unavailable())?.port(),
        None => 0,
    };
    let snapshot = new_attempt(oauth, login_id, port, now_ms, target, notes, proxy)?;
    Ok((snapshot, listener))
}

async fn bind_codex_callback(ports: &[u16]) -> Result<TcpListener, OAuthFlowError> {
    let mut listener_error = false;
    for &port in ports {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {}
            Err(_) => listener_error = true,
        }
    }
    Err(OAuthFlowError::new(
        if listener_error {
            OAuthFlowErrorCode::ListenerUnavailable
        } else {
            OAuthFlowErrorCode::CallbackPortUnavailable
        },
        "OAuth callback ports 1455 and 1457 are unavailable",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::chatgpt::connector::oauth::BASIS_POINTS_OAUTH_REDIRECT_URI;

    #[tokio::test]
    async fn siwc_redirect_uses_the_reserved_loopback_listener() {
        let oauth = CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::Siwc, None)
            .unwrap()
            .with_siwc_registration("urn:uuid:synthetic-host".into(), None)
            .unwrap();
        let (snapshot, listener) = new_browser_attempt(
            &oauth,
            "synthetic-login".into(),
            42,
            Some("account"),
            None,
            None,
        )
        .await
        .unwrap();
        let address = listener.unwrap().local_addr().unwrap();
        assert!(address.ip().is_loopback());
        assert_eq!(
            snapshot.pending.redirect_uri(),
            format!("http://{address}/auth/callback")
        );
        assert_eq!(snapshot.target_account_id.as_deref(), Some("account"));
    }

    #[tokio::test]
    async fn excel_keeps_the_registered_add_in_redirect_without_a_listener() {
        let oauth =
            CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::ExcelBps, None).unwrap();
        let (snapshot, listener) =
            new_browser_attempt(&oauth, "synthetic-login".into(), 42, None, None, None)
                .await
                .unwrap();
        assert!(listener.is_none());
        assert_eq!(
            snapshot.pending.redirect_uri(),
            BASIS_POINTS_OAUTH_REDIRECT_URI
        );
    }

    #[tokio::test]
    async fn codex_binding_does_not_disturb_the_existing_listener() {
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = first.local_addr().unwrap();
        assert_eq!(
            bind_codex_callback(&[address.port()])
                .await
                .unwrap_err()
                .code,
            OAuthFlowErrorCode::CallbackPortUnavailable
        );
        let second = bind_codex_callback(&[address.port(), 0]).await.unwrap();
        assert_ne!(second.local_addr().unwrap().port(), address.port());
        let _client = tokio::net::TcpStream::connect(address).await.unwrap();
        first.accept().await.unwrap();
    }
}
