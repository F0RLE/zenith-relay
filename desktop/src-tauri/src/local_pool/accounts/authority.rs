pub(in crate::local_pool) mod diagnostics;
mod lock;
mod shutdown;

use super::credentials::CredentialStore;
use crate::local_pool::{state::DesktopState, store::AccountRefreshFence};
pub use lock::{ProcessAccountGuard, ProcessAccountLocks, ProcessLockConfig, ProcessLockError};
pub(crate) use shutdown::{ExitAction, RenewalShutdown};
use std::{path::PathBuf, sync::Arc};
pub use zenith_relay_core::providers::chatgpt::connector::authority::{
    AccountMetadataSink, CodexRefreshClient, CredentialPersistence, MetadataSinkError,
    StoredRefreshAdapter,
};

pub(in crate::local_pool) fn account_refresh_adapter<B, C>(
    state: &DesktopState,
    credentials: CredentialStore<B>,
    client: Arc<C>,
    skew_ms: u64,
    fence: Option<AccountRefreshFence>,
) -> Result<StoredRefreshAdapter<B, C>, ProcessLockError> {
    let locks = ProcessAccountLocks::with_config(state.transient_root(), Default::default())?;
    let owner = Arc::downgrade(&state.owner);
    Ok(StoredRefreshAdapter::new(
        credentials,
        client,
        Arc::new(locks),
        skew_ms,
        move |grant, action| {
            let Some(owner) = owner.upgrade() else {
                return false;
            };
            let state = DesktopState { owner };
            state.store().is_ok_and(|store| {
                fence.as_ref().is_none_or(|expected| {
                    expected.account_id == grant.local_account_id()
                        && store.ensure_account_refresh_current(expected).is_ok()
                }) && store
                    .account(grant.local_account_id())
                    .is_some_and(|record| record.authorize_grant(grant, action).is_ok())
            })
        },
    ))
}

#[cfg(test)]
pub fn default_refresh_adapter<B, C>(
    root: PathBuf,
    credentials: CredentialStore<B>,
    client: Arc<C>,
    skew_ms: u64,
) -> Result<StoredRefreshAdapter<B, C>, ProcessLockError> {
    refresh_adapter_with_config(
        root,
        credentials,
        client,
        skew_ms,
        ProcessLockConfig::default(),
    )
}

#[cfg(test)]
pub fn refresh_adapter_with_config<B, C>(
    root: PathBuf,
    credentials: CredentialStore<B>,
    client: Arc<C>,
    skew_ms: u64,
    config: ProcessLockConfig,
) -> Result<StoredRefreshAdapter<B, C>, ProcessLockError> {
    let locks = Arc::new(ProcessAccountLocks::with_config(root, config)?);
    Ok(StoredRefreshAdapter::new(
        credentials,
        client,
        locks,
        skew_ms,
        |_, _| true,
    ))
}

pub fn credential_persistence<B, M>(
    credentials: CredentialStore<B>,
    metadata: Arc<M>,
    root: PathBuf,
) -> CredentialPersistence<B, M> {
    let locks = Arc::new(
        ProcessAccountLocks::with_config(root, ProcessLockConfig::default())
            .expect("default credential lock config is valid"),
    );
    CredentialPersistence::new(credentials, metadata, locks)
}

#[cfg(test)]
mod tests;
