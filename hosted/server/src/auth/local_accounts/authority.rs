use super::store::{Account, MAX_ACCOUNTS, Secret, Store};
use futures_util::future::BoxFuture;
use std::sync::{Arc, Mutex};
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;
use zenith_relay_core::{
    accounts::{
        AccountAuthState, SecretBackend, SecretBackendError, TOKEN_REFRESH_SKEW_MS, TokenAuthority,
        TokenPersistenceAdapter, TokenRefreshAdapter, TokenRefreshFailure, TokenRefreshFailureKind,
    },
    providers::access::AuthSwitches,
    providers::chatgpt::{
        OAuthClientKind, SiwcRegistration,
        connector::{
            authority::{
                AccountMetadataSink, CodexRefreshClient, CredentialLockError, CredentialLocks,
                CredentialPersistence, MetadataSinkError, StoredRefreshAdapter,
            },
            credentials::{CredentialRefresh, CredentialStore, StoredCodexCredentials},
            oauth::{
                CodexOAuthClient,
                siwc::{PendingSiwcRefresh, SiwcRefreshGrant},
            },
        },
    },
    providers::connectors::{AccountAction, AccountConnector},
};

pub(super) type SharedStore = Arc<Mutex<Store>>;

pub(super) struct Authorization {
    policy: AuthSwitches,
    pub authority: Arc<TokenAuthority>,
    pub refresh: Arc<dyn TokenRefreshAdapter>,
    pub persist: Arc<dyn TokenPersistenceAdapter>,
    pub host: Arc<Host>,
}

impl Authorization {
    pub fn new(store: SharedStore, policy: AuthSwitches) -> Result<Self, &'static str> {
        let host = Arc::new(Host {
            store,
            gates: Gates::default(),
        });
        let credentials = CredentialStore::new(host.clone());
        let active = host.clone();
        Ok(Self {
            policy,
            authority: Arc::new(
                TokenAuthority::new(MAX_ACCOUNTS).map_err(|_| "invalid local account capacity")?,
            ),
            refresh: Arc::new(StoredRefreshAdapter::new(
                credentials.clone(),
                host.clone(),
                host.clone(),
                TOKEN_REFRESH_SKEW_MS,
                move |grant, action| active.allowed(grant, action),
            )),
            persist: Arc::new(CredentialPersistence::new(
                credentials,
                host.clone(),
                host.clone(),
            )),
            host,
        })
    }

    pub fn register(
        &self,
        account: &Account,
        credential: &StoredCodexCredentials,
    ) -> Result<bool, &'static str> {
        if !account.allows_grant(self.policy, credential, AccountAction::Prepare) {
            return Err("credential does not belong to this connection");
        }
        self.authority
            .register_if_absent(
                credential.local_account_id(),
                credential
                    .to_token_set()
                    .map_err(|_| "invalid credential")?,
                account.operating.auth,
            )
            .map_err(|_| "local credential authority is unavailable")
    }
}

#[derive(Default)]
pub(super) struct Gates(
    Mutex<std::collections::HashMap<Uuid, std::sync::Weak<tokio::sync::Mutex<()>>>>,
);

impl Gates {
    pub fn gate(&self, id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = zenith_relay_core::poison::mutex(&self.0);
        if let Some(gate) = gates.get(&id).and_then(std::sync::Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, gate| gate.strong_count() != 0);
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        gates.insert(id, Arc::downgrade(&gate));
        gate
    }
}

pub(super) struct Host {
    store: SharedStore,
    gates: Gates,
}

impl Host {
    fn allowed(&self, grant: &StoredCodexCredentials, action: AccountAction) -> bool {
        let Ok(binding) = Uuid::parse_str(grant.local_account_id()) else {
            return false;
        };
        self.store.lock().is_ok_and(|store| {
            store
                .accounts
                .iter()
                .find(|row| row.operating.binding == binding)
                .is_some_and(|row| row.allows_grant(store.auth, grant, action))
        })
    }

    pub async fn lock_account(&self, id: Uuid) -> OwnedMutexGuard<()> {
        self.gates.gate(id).lock_owned().await
    }

    pub fn try_lock_account(&self, id: Uuid) -> Option<OwnedMutexGuard<()>> {
        self.gates.gate(id).try_lock_owned().ok()
    }

    fn update(
        &self,
        binding: Uuid,
        edit: impl FnOnce(&mut Account) -> Result<bool, SecretBackendError>,
    ) -> Result<(), SecretBackendError> {
        let mut store = self.store.lock().map_err(|_| SecretBackendError)?;
        let mut accounts = store.accounts.clone();
        let account = accounts
            .iter_mut()
            .find(|row| row.operating.binding == binding && row.trash.is_none())
            .ok_or(SecretBackendError)?;
        if edit(account)? {
            store.save(&accounts).map_err(|_| SecretBackendError)?;
            store.accounts = accounts;
        }
        Ok(())
    }

    fn client(
        &self,
        id: &str,
        kind: OAuthClientKind,
    ) -> Result<CodexOAuthClient, TokenRefreshFailure> {
        let unavailable = || {
            TokenRefreshFailure::new(
                TokenRefreshFailureKind::Transient,
                "local_account_route_unavailable",
            )
        };
        let binding = Uuid::parse_str(id).map_err(|_| unavailable())?;
        let store = self.store.lock().map_err(|_| unavailable())?;
        let account = store
            .accounts
            .iter()
            .find(|row| {
                row.operating.binding == binding && row.trash.is_none() && row.method == kind
            })
            .ok_or_else(unavailable)?;
        let grant = account.stored_credential().ok_or_else(unavailable)?;
        if !account.allows_grant(store.auth, &grant, AccountAction::Renew) {
            return Err(unavailable());
        }
        let proxy = account.proxy().map_err(|_| unavailable())?;
        CodexOAuthClient::new_with_proxy_for_kind(kind, proxy.as_ref()).map_err(|_| unavailable())
    }
}

impl CredentialLocks for Host {
    fn acquire<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, CredentialLockError>> {
        Box::pin(async move {
            let binding = Uuid::parse_str(id).map_err(|_| CredentialLockError::InvalidIdentity)?;
            let id = self
                .store
                .lock()
                .map_err(|_| CredentialLockError::Io)?
                .accounts
                .iter()
                .find(|row| row.operating.binding == binding && row.trash.is_none())
                .ok_or(CredentialLockError::InvalidIdentity)?
                .id;
            Ok(Box::new(self.lock_account(id).await) as Box<dyn Send>)
        })
    }
}

fn secret_ref(reference: &str) -> Result<(Uuid, bool), SecretBackendError> {
    let reference = reference
        .strip_prefix("account:codex:")
        .ok_or(SecretBackendError)?;
    let (id, slot) = reference.split_once(':').unwrap_or((reference, ""));
    let rotation = match slot {
        "" => false,
        "oauth-rotation" | "siwc-rotation" => true,
        _ => return Err(SecretBackendError),
    };
    Ok((
        Uuid::parse_str(id).map_err(|_| SecretBackendError)?,
        rotation,
    ))
}

impl SecretBackend for Host {
    fn save(&self, reference: &str, value: &str) -> Result<(), SecretBackendError> {
        let (id, rotation) = secret_ref(reference)?;
        self.update(id, |account| {
            if rotation {
                account.operating.rotation = Some(Secret(value.into()));
            } else {
                let new = StoredCodexCredentials::from_secret_json(value)
                    .map_err(|_| SecretBackendError)?;
                if !account.method.owns_grant(&id.to_string(), &new) {
                    return Err(SecretBackendError);
                }
                account.registration = new.siwc_registration().cloned();
                account.operating.secret = Some(Secret(value.into()));
                account.credential = None;
            }
            Ok(true)
        })
    }

    fn load(&self, reference: &str) -> Result<Option<String>, SecretBackendError> {
        let (id, rotation) = secret_ref(reference)?;
        let store = self.store.lock().map_err(|_| SecretBackendError)?;
        let Some(account) = store
            .accounts
            .iter()
            .find(|row| row.operating.binding == id && row.trash.is_none())
        else {
            return Ok(None);
        };
        if rotation {
            Ok(account
                .operating
                .rotation
                .as_ref()
                .map(|secret| secret.0.clone()))
        } else if let Some(secret) = &account.operating.secret {
            account.stored_credential().ok_or(SecretBackendError)?;
            Ok(Some(secret.0.clone()))
        } else {
            account
                .stored_credential()
                .map(|c| c.to_secret_json().map_err(|_| SecretBackendError))
                .transpose()
        }
    }

    fn delete(&self, reference: &str) -> Result<(), SecretBackendError> {
        let (id, rotation) = secret_ref(reference)?;
        if !rotation {
            // Account disposition owns deletion of the encrypted record.
            return Err(SecretBackendError);
        }
        self.update(id, |account| {
            Ok(account.operating.rotation.take().is_some())
        })
    }
}

impl AccountMetadataSink for Host {
    fn persist_generation<'a>(
        &'a self,
        _: &'a str,
        _: u64,
        _: u64,
    ) -> BoxFuture<'a, Result<(), MetadataSinkError>> {
        // The generation and issue time are already in the encrypted credential.
        Box::pin(async { Ok(()) })
    }

    fn persist_auth_state<'a>(
        &'a self,
        id: &'a str,
        state: AccountAuthState,
    ) -> BoxFuture<'a, Result<(), MetadataSinkError>> {
        Box::pin(async move {
            self.update(
                Uuid::parse_str(id).map_err(|_| MetadataSinkError)?,
                |account| {
                    if account.operating.auth == state {
                        return Ok(false);
                    }
                    account.operating.auth = state;
                    Ok(true)
                },
            )
            .map_err(|_| MetadataSinkError)
        })
    }
}

impl CodexRefreshClient for Host {
    fn refresh<'a>(
        &'a self,
        id: &'a str,
        provider: Option<&'a str>,
        token: &'a str,
        now: u64,
        kind: OAuthClientKind,
    ) -> BoxFuture<'a, Result<CredentialRefresh, TokenRefreshFailure>> {
        Box::pin(async move {
            CodexRefreshClient::refresh(&self.client(id, kind)?, id, provider, token, now, kind)
                .await
        })
    }

    fn refresh_siwc<'a>(
        &'a self,
        id: &'a str,
        registration: &'a SiwcRegistration,
        grant: SiwcRefreshGrant<'a>,
        now: u64,
    ) -> BoxFuture<'a, Result<PendingSiwcRefresh, TokenRefreshFailure>> {
        Box::pin(async move {
            self.client(id, OAuthClientKind::Siwc)?
                .refresh_siwc(id, registration, grant, now)
                .await
        })
    }

    fn verify_siwc_refresh<'a>(
        &'a self,
        id: &'a str,
        pending: PendingSiwcRefresh,
        now: u64,
    ) -> BoxFuture<'a, Result<CredentialRefresh, TokenRefreshFailure>> {
        Box::pin(async move {
            self.client(id, OAuthClientKind::Siwc)?
                .verify_siwc_refresh(id, pending, now)
                .await
        })
    }
}
