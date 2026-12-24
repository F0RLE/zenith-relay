use super::super::{
    authority::CodexRefreshClient,
    credentials::CredentialRefresh,
    oauth::{
        CodexOAuthClient, OAuthClientKind,
        siwc::{PendingSiwcRefresh, SiwcRefreshGrant, SiwcRegistration},
    },
};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use futures_util::future::BoxFuture;
use std::collections::{HashMap, HashSet};
use zenith_relay_core::{ProxyConfig, accounts::TokenRefreshFailure};

type RefreshFuture<'a, T> = BoxFuture<'a, std::result::Result<T, TokenRefreshFailure>>;

pub struct ProxyRefreshClient {
    direct: CodexOAuthClient,
    direct_accounts: HashSet<String>,
    clients: HashMap<String, CodexOAuthClient>,
}

impl ProxyRefreshClient {
    pub fn new(proxies: impl IntoIterator<Item = (String, Option<ProxyConfig>)>) -> Result<Self> {
        let direct = refresh_client(OAuthClientKind::Codex, None).map_err(|_| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                "failed to initialize account refresh client",
            )
        })?;
        let mut direct_accounts = HashSet::new();
        let mut clients = HashMap::new();
        for (account_id, proxy) in proxies {
            match proxy {
                Some(proxy) => {
                    let client =
                        refresh_client(OAuthClientKind::Codex, Some(&proxy)).map_err(|_| {
                            LocalPoolError::new(
                                ErrorCode::InvalidState,
                                "failed to initialize account proxy client",
                            )
                        })?;
                    clients.insert(account_id, client);
                }
                None => {
                    direct_accounts.insert(account_id);
                }
            }
        }
        Ok(Self {
            direct,
            direct_accounts,
            clients,
        })
    }

    fn client_for_account(
        &self,
        account_id: &str,
    ) -> std::result::Result<&CodexOAuthClient, TokenRefreshFailure> {
        self.clients
            .get(account_id)
            .or_else(|| {
                self.direct_accounts
                    .contains(account_id)
                    .then_some(&self.direct)
            })
            .ok_or_else(|| TokenRefreshFailure::before_send("proxy_client_missing"))
    }

    fn with_account_route<'a, T: 'a>(
        &'a self,
        account_id: &str,
        refresh: impl FnOnce(&'a CodexOAuthClient) -> RefreshFuture<'a, T>,
    ) -> RefreshFuture<'a, T> {
        match self.client_for_account(account_id) {
            Ok(client) => refresh(client),
            Err(error) => Box::pin(async move { Err(error) }),
        }
    }
}

pub(in crate::local_pool::accounts) fn refresh_client(
    kind: OAuthClientKind,
    proxy: Option<&ProxyConfig>,
) -> std::result::Result<CodexOAuthClient, super::super::oauth::OAuthError> {
    let client = CodexOAuthClient::new_with_proxy_for_kind(kind, proxy)?;
    #[cfg(windows)]
    let client = client.with_siwc_refresh_delay(zenith_relay_windows_power::refresh_delay);
    Ok(client)
}

impl CodexRefreshClient for ProxyRefreshClient {
    fn siwc_refresh_delay(&self) -> Option<std::time::Duration> {
        self.direct.siwc_refresh_delay()
    }

    fn refresh_siwc<'a>(
        &'a self,
        local_account_id: &'a str,
        registration: &'a SiwcRegistration,
        grant: SiwcRefreshGrant<'a>,
        now_ms: u64,
    ) -> RefreshFuture<'a, PendingSiwcRefresh> {
        self.with_account_route(local_account_id, |client| {
            client.refresh_siwc(local_account_id, registration, grant, now_ms)
        })
    }
    fn verify_siwc_refresh<'a>(
        &'a self,
        local_account_id: &'a str,
        pending: PendingSiwcRefresh,
        now_ms: u64,
    ) -> RefreshFuture<'a, CredentialRefresh> {
        self.with_account_route(local_account_id, |client| {
            client.verify_siwc_refresh(local_account_id, pending, now_ms)
        })
    }
    fn refresh<'a>(
        &'a self,
        local_account_id: &'a str,
        provider_account_id: Option<&'a str>,
        refresh_token: &'a str,
        now_ms: u64,
        kind: OAuthClientKind,
    ) -> RefreshFuture<'a, CredentialRefresh> {
        self.with_account_route(local_account_id, |client| {
            client.refresh(
                local_account_id,
                provider_account_id,
                refresh_token,
                now_ms,
                kind,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refresh_only_uses_explicitly_configured_account_routes() {
        let proxy = ProxyConfig::parse("http://127.0.0.1:8080").unwrap();
        let client = ProxyRefreshClient::new([
            ("synthetic-direct".to_string(), None),
            ("synthetic-proxied".to_string(), Some(proxy)),
        ])
        .unwrap();
        assert!(std::ptr::eq(
            client.client_for_account("synthetic-direct").unwrap(),
            &client.direct
        ));
        // A proxied account never degrades to the shared direct client.
        assert!(std::ptr::eq(
            client.client_for_account("synthetic-proxied").unwrap(),
            client.clients.get("synthetic-proxied").unwrap()
        ));
        assert!(!std::ptr::eq(
            client.client_for_account("synthetic-proxied").unwrap(),
            &client.direct
        ));
        let failure = client
            .with_account_route("synthetic-missing", |_| Box::pin(async { Ok(()) }))
            .await
            .unwrap_err();
        assert_eq!(
            failure.stage,
            Some(zenith_relay_core::accounts::TokenRefreshStage::Preflight)
        );
        assert_eq!(failure.code, "proxy_client_missing");
    }
}
