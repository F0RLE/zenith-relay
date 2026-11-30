use super::super::{
    authority::CodexRefreshClient,
    credentials::CredentialRefresh,
    oauth::{
        CodexOAuthClient, OAuthClientKind,
        siwc::{PendingSiwcRefresh, SiwcRegistration},
    },
};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use futures_util::future::BoxFuture;
use std::collections::{HashMap, HashSet};
use zenith_relay_core::{
    ProxyConfig,
    accounts::{TokenRefreshFailure, TokenRefreshFailureKind},
};

type RefreshFuture<'a, T> = BoxFuture<'a, std::result::Result<T, TokenRefreshFailure>>;

pub struct ProxyRefreshClient {
    direct: CodexOAuthClient,
    direct_accounts: HashSet<String>,
    clients: HashMap<String, CodexOAuthClient>,
}

impl ProxyRefreshClient {
    pub fn new(proxies: impl IntoIterator<Item = (String, Option<ProxyConfig>)>) -> Result<Self> {
        let direct = CodexOAuthClient::new_with_proxy(None).map_err(|_| {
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
                    let client = CodexOAuthClient::new_with_proxy(Some(&proxy)).map_err(|_| {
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
            .ok_or_else(|| {
                TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "proxy_client_missing")
            })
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

impl CodexRefreshClient for ProxyRefreshClient {
    fn refresh_siwc<'a>(
        &'a self,
        local_account_id: &'a str,
        registration: &'a SiwcRegistration,
        refresh_token: &'a str,
        now_ms: u64,
    ) -> RefreshFuture<'a, PendingSiwcRefresh> {
        self.with_account_route(local_account_id, |client| {
            client.refresh_siwc(local_account_id, registration, refresh_token, now_ms)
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
        let client = ProxyRefreshClient::new([("synthetic-direct".to_string(), None)]).unwrap();
        assert!(std::ptr::eq(
            client.client_for_account("synthetic-direct").unwrap(),
            &client.direct
        ));
        let failure = client
            .with_account_route("synthetic-missing", |_| Box::pin(async { Ok(()) }))
            .await
            .unwrap_err();
        assert_eq!(failure.kind, TokenRefreshFailureKind::Transient);
        assert_eq!(failure.code, "proxy_client_missing");
    }
}
