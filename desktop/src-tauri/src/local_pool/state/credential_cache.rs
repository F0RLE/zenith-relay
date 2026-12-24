use super::DesktopState;
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, StoredCodexCredentials},
        proxy::ProxyRoute,
    },
    error::{ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
    store::secret_store,
};
use std::{cell::LazyCell, collections::HashMap, sync::Arc};
use zenith_relay_core::providers::chatgpt::{
    OAuthClientKind,
    connector::credentials::{require_plan_permission, validate_pool_credential_permission},
    credit_balance_key,
};
use zenith_relay_core::providers::connectors::{AccountAction, AccountConnector, AccountHost};

/// Redacted account facts shared by inventory, scheduling, and quota readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AccountCredentialFacts {
    pub credit_balance_key: Option<[u8; 32]>,
    pub oauth_client_kind: OAuthClientKind,
    pub has_oauth: bool,
    pub has_refresh_token: bool,
    pub gateway_binding_available: bool,
    pub plan_use_enabled: bool,
    pub expires_at_ms: Option<u64>,
    pub agent_identity: bool,
    pub has_provider_account_id: bool,
    pub has_account_proxy: bool,
    pub account_proxy_valid: bool,
    pub bypass_common_proxy: bool,
}

impl AccountCredentialFacts {
    pub(crate) fn from_stored(credentials: &StoredCodexCredentials) -> Self {
        let proxy_url = credentials.proxy_url();
        Self {
            credit_balance_key: credentials
                .provider_account_id()
                .and_then(credit_balance_key),
            oauth_client_kind: credentials.oauth_client_kind(),
            has_oauth: credentials.has_oauth(),
            has_refresh_token: credentials.refresh_token().is_some(),
            gateway_binding_available: credentials
                .oauth_client_kind()
                .check_action(
                    AccountHost::Desktop,
                    credentials,
                    AccountAction::GatewayBinding,
                )
                .is_ok(),
            plan_use_enabled: require_plan_permission(credentials).is_ok(),
            expires_at_ms: credentials.expires_at_ms(),
            agent_identity: credentials.is_agent_identity(),
            has_provider_account_id: credentials.provider_account_id().is_some(),
            has_account_proxy: proxy_url.is_some(),
            account_proxy_valid: proxy_url
                .is_some_and(|url| zenith_relay_core::ProxyConfig::parse(url).is_ok()),
            bypass_common_proxy: credentials.bypass_common_proxy(),
        }
    }

    pub(crate) fn basis_points_available(self) -> bool {
        self.has_oauth
            && !self.agent_identity
            && self.oauth_client_kind == OAuthClientKind::ExcelBps
    }

    pub(in crate::local_pool) fn permits_pool(self, image_pool_enabled: bool) -> bool {
        validate_pool_credential_permission(
            self.oauth_client_kind,
            self.plan_use_enabled,
            image_pool_enabled,
        )
        .is_ok()
    }

    pub(crate) fn access_only_expiry_ms(self) -> Option<u64> {
        if self.has_refresh_token {
            None
        } else {
            self.expires_at_ms
        }
    }

    pub(crate) fn proxy_route(self) -> ProxyRoute {
        ProxyRoute {
            has_account_proxy: self.has_account_proxy,
            account_proxy_valid: self.account_proxy_valid,
            bypass_common_proxy: self.bypass_common_proxy,
        }
    }
}

/// Gateway assembly borrows the stored credential from the same revision as its facts.
pub(crate) struct CachedAccountCredential {
    pub stored: StoredCodexCredentials,
    pub facts: AccountCredentialFacts,
}

#[derive(Default)]
pub(super) struct CredentialCache {
    generation: u64,
    by_id: HashMap<String, Option<Arc<CachedAccountCredential>>>,
}

enum CacheRead {
    Inventory,
    Scoped,
}

impl CredentialCache {
    fn sync_generation(&mut self, generation: u64) {
        if self.generation != generation {
            self.generation = generation;
            self.by_id.clear();
        }
    }

    fn project<'a, T>(
        &mut self,
        account_ids: impl IntoIterator<Item = &'a str>,
        scope: CacheRead,
        generation: impl Fn() -> u64,
        load: impl Fn(&str) -> Result<Option<StoredCodexCredentials>>,
        project: impl Fn(Option<&Arc<CachedAccountCredential>>) -> T,
    ) -> Result<HashMap<String, T>> {
        self.sync_generation(generation());
        let projected: Result<HashMap<_, _>> = account_ids
            .into_iter()
            .map(|id| {
                if let Some(cached) = self.by_id.get(id) {
                    return Ok((id.to_owned(), project(cached.as_ref())));
                }
                let loaded = load(id)?.map(|stored| {
                    Arc::new(CachedAccountCredential {
                        facts: AccountCredentialFacts::from_stored(&stored),
                        stored,
                    })
                });
                let value = project(loaded.as_ref());
                self.by_id.insert(id.to_owned(), loaded);
                Ok((id.to_owned(), value))
            })
            .collect();
        if let Ok(inventory) = &projected
            && matches!(scope, CacheRead::Inventory)
        {
            self.by_id.retain(|id, _| inventory.contains_key(id));
        }
        // A write during this read makes the cached values ineligible for reuse.
        self.sync_generation(generation());
        projected
    }
}

impl DesktopState {
    pub(super) fn cached_account_credentials(
        &self,
        accounts: &[LocalAccountRecord],
    ) -> Result<HashMap<String, Option<Arc<CachedAccountCredential>>>> {
        self.project_cached_credentials(inventory_ids(accounts), CacheRead::Inventory, |row| {
            row.cloned()
        })
    }

    pub(crate) fn cached_account_credential_facts(
        &self,
        accounts: &[LocalAccountRecord],
    ) -> Result<HashMap<String, Option<AccountCredentialFacts>>> {
        self.project_cached_credentials(inventory_ids(accounts), CacheRead::Inventory, |row| {
            row.map(|row| row.facts)
        })
    }

    pub(in crate::local_pool) fn scoped_account_credential_facts<'a>(
        &self,
        account_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashMap<String, Option<AccountCredentialFacts>>> {
        self.project_cached_credentials(account_ids, CacheRead::Scoped, |row| {
            row.map(|row| row.facts)
        })
    }

    pub(in crate::local_pool) fn account_credential_facts(
        &self,
        account_id: &str,
    ) -> Result<Option<AccountCredentialFacts>> {
        self.scoped_account_credential_facts(std::iter::once(account_id))
            .map(|mut facts| facts.remove(account_id).flatten())
    }

    /// Reject denied manual jobs before waiting on a provider's retry floor.
    /// This cache never replaces the fresh grant check at dispatch.
    pub(in crate::local_pool) fn check_cached_account(
        &self,
        account: &LocalAccountRecord,
        action: zenith_relay_core::providers::connectors::AccountAction,
    ) -> Result<()> {
        let id = account.account.id.as_str();
        self.project_cached_credentials([id], CacheRead::Scoped, |row| {
            row.ok_or_else(|| LocalPoolError::invalid_state("account credentials are missing"))
                .and_then(|row| account.authorize_grant(&row.stored, action))
        })?
        .remove(id)
        .expect("requested a single account")
    }

    fn project_cached_credentials<'a, T>(
        &self,
        account_ids: impl IntoIterator<Item = &'a str>,
        scope: CacheRead,
        project: impl Fn(Option<&Arc<CachedAccountCredential>>) -> T,
    ) -> Result<HashMap<String, T>> {
        let mut cache = self.credential_cache.lock().map_err(|_| {
            LocalPoolError::new(ErrorCode::Io, "credential cache lock is unavailable")
        })?;
        let store = LazyCell::new(|| CredentialStore::from_backend(NativeSecretBackend));
        cache.project(
            account_ids,
            scope,
            secret_store::generation,
            |id| {
                store.load(id).map_err(|error| {
                    LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error.to_string())
                })
            },
            project,
        )
    }
}

fn inventory_ids(accounts: &[LocalAccountRecord]) -> impl Iterator<Item = &str> {
    accounts.iter().map(|record| record.account.id.as_str())
}

#[cfg(test)]
mod tests;
