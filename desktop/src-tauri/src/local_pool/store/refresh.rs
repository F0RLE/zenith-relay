//! Desktop observation fences. Revisions are durable, monotonic and secret-free;
//! restoring a previous record never restores permission for an older read.

use super::{
    LocalPoolStore,
    refresh_revisions::{advance_revision, reconcile_revisions, valid_revision_index},
    serialize_state,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const STATE_REFRESH_REVISIONS: &str = "account_refresh_revisions";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccountRefreshFence {
    pub account_id: String,
    revision: u64,
    configuration_revision: u64,
}

impl AccountRefreshFence {
    pub(crate) fn identity(&self) -> zenith_relay_core::scheduler::refresh::RefreshIdentity {
        zenith_relay_core::scheduler::refresh::RefreshIdentity::new(
            zenith_relay_core::scheduler::account_member_key(&self.account_id),
            self.revision,
            self.configuration_revision,
        )
    }
}

pub(crate) struct AppliedAccountRefresh<T> {
    pub previous_account: LocalAccountRecord,
    pub account: LocalAccountRecord,
    pub refresh_result: T,
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RefreshRevisions {
    clock: u64,
    configuration: u64,
    accounts: BTreeMap<String, u64>,
}

impl RefreshRevisions {
    pub(super) fn initialize(accounts: &[LocalAccountRecord]) -> Result<Self> {
        Self::default().with_accounts(&[], accounts)
    }

    pub(super) fn validate(&self, accounts: &[LocalAccountRecord]) -> Result<()> {
        if self.configuration > self.clock
            || !valid_revision_index(
                self.clock,
                &self.accounts,
                accounts.iter().map(|account| account.account.id.as_str()),
            )
        {
            return Err(invalid_revisions());
        }
        Ok(())
    }

    pub(super) fn with_accounts(
        &self,
        previous_accounts: &[LocalAccountRecord],
        accounts: &[LocalAccountRecord],
    ) -> Result<Self> {
        let (clock, accounts) = reconcile_revisions(
            self.clock,
            &self.accounts,
            previous_accounts,
            accounts,
            |account| account.account.id.as_str(),
            same_account_scope,
        )
        .ok_or_else(invalid_revisions)?;
        Ok(Self {
            clock,
            configuration: self.configuration,
            accounts,
        })
    }

    fn advance_configuration(&mut self) -> Result<()> {
        self.configuration = advance_revision(&mut self.clock).ok_or_else(invalid_revisions)?;
        Ok(())
    }
}

impl LocalPoolStore {
    pub(crate) fn refresh_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.refresh_changed.subscribe()
    }

    pub(crate) fn notify_refresh_changed(&self) {
        self.refresh_changed
            .send_modify(|refresh_revision| *refresh_revision = refresh_revision.wrapping_add(1));
    }

    pub(super) fn next_account_refresh_revisions(
        &self,
        accounts: Option<&[LocalAccountRecord]>,
        gateway: Option<&GatewaySettings>,
    ) -> Result<Option<RefreshRevisions>> {
        let configuration_changed = gateway.is_some_and(|gateway| {
            self.gateway.common_proxy_configured != gateway.common_proxy_configured
                || self.gateway.account_proxy_required != gateway.account_proxy_required
                || self.gateway.quota_request_timeout_seconds
                    != gateway.quota_request_timeout_seconds
        });
        let mut revisions = match accounts {
            Some(accounts) => self
                .refresh_revisions
                .with_accounts(&self.accounts, accounts)?,
            None if configuration_changed => self.refresh_revisions.clone(),
            None => return Ok(None),
        };
        if configuration_changed {
            revisions.advance_configuration()?;
        }
        Ok((revisions != self.refresh_revisions).then_some(revisions))
    }

    pub(super) fn refresh_eligibility_changed(&self, accounts: &[LocalAccountRecord]) -> bool {
        // Usage/quota/model observations do not trigger inventory-wide scans.
        // Fresh-login eligibility may change without an identity revision.
        self.accounts.len() != accounts.len()
            || self
                .accounts
                .iter()
                .zip(accounts)
                .any(|(previous_account, current_account)| {
                    previous_account.account.id != current_account.account.id
                        || previous_account.account.in_pool != current_account.account.in_pool
                        || previous_account.quota_limits != current_account.quota_limits
                        || previous_account
                            .account
                            .is_automatic_quota_monitoring_eligible()
                            != current_account
                                .account
                                .is_automatic_quota_monitoring_eligible()
                })
    }

    pub(crate) fn account_refresh_scope(
        &self,
        account_id: &str,
    ) -> Result<(&LocalAccountRecord, AccountRefreshFence)> {
        let account = self
            .account(account_id)
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
        Ok((account, self.account_refresh_fence(account_id)?))
    }

    /// Looks up the revision for an account already found under the store lock.
    pub(crate) fn account_refresh_fence(&self, account_id: &str) -> Result<AccountRefreshFence> {
        let revision = self
            .refresh_revisions
            .accounts
            .get(account_id)
            .copied()
            .ok_or_else(invalid_revisions)?;
        Ok(AccountRefreshFence {
            account_id: account_id.into(),
            revision,
            configuration_revision: self.refresh_revisions.configuration,
        })
    }

    pub(crate) fn ensure_account_refresh_current(
        &self,
        expected: &AccountRefreshFence,
    ) -> Result<()> {
        if self.refresh_revisions.accounts.get(&expected.account_id) != Some(&expected.revision)
            || self.refresh_revisions.configuration != expected.configuration_revision
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "account changed during refresh",
            ));
        }
        Ok(())
    }

    /// The caller holds DesktopState's store lock across comparison and commit.
    /// The callback receives the latest record and a separate working copy.
    pub(crate) fn apply_account_refresh<T>(
        &mut self,
        expected: &AccountRefreshFence,
        apply: impl FnOnce(&LocalAccountRecord, &mut LocalAccountRecord) -> Result<T>,
    ) -> Result<AppliedAccountRefresh<T>> {
        self.ensure_account_refresh_current(expected)?;
        let previous_account = self
            .account(&expected.account_id)
            .ok_or_else(invalid_revisions)?;
        let mut account = previous_account.clone();
        let refresh_result = apply(previous_account, &mut account)?;
        if account.account.id != previous_account.account.id
            || !same_account_scope(previous_account, &account)
        {
            return Err(LocalPoolError::invalid_state(
                "refresh cannot change account configuration",
            ));
        }
        let previous_account = previous_account.clone();
        self.upsert_account(account.clone())?;
        Ok(AppliedAccountRefresh {
            previous_account,
            account,
            refresh_result,
        })
    }

    /// Called under setup_guard before a login/import or secret-backed route
    /// change. Even failed/rolled-back mutations retire pre-existing reads.
    /// Ordinary TokenAuthority generation updates do not call this method.
    pub(crate) fn invalidate_account_refresh(&mut self, account_ids: &[&str]) -> Result<()> {
        let mut updated_revisions = self.refresh_revisions.clone();
        for account_id in account_ids {
            if let Some(revision) = updated_revisions.accounts.get_mut(*account_id) {
                *revision =
                    advance_revision(&mut updated_revisions.clock).ok_or_else(invalid_revisions)?;
            }
        }
        self.persist_refresh_revisions(updated_revisions)
    }

    /// The common proxy URL is secret-backed, so changing one configured URL
    /// to another must invalidate reads even when the settings boolean is equal.
    pub(crate) fn invalidate_refresh_configuration(&mut self) -> Result<()> {
        let mut updated_revisions = self.refresh_revisions.clone();
        updated_revisions.advance_configuration()?;
        self.persist_refresh_revisions(updated_revisions)
    }

    fn persist_refresh_revisions(&mut self, updated_revisions: RefreshRevisions) -> Result<()> {
        if updated_revisions != self.refresh_revisions {
            self.database.replace_state_json(&[(
                STATE_REFRESH_REVISIONS,
                serialize_state(&updated_revisions)?,
            )])?;
            self.refresh_revisions = updated_revisions;
            self.notify_refresh_changed();
        }
        Ok(())
    }
}

pub(super) fn same_account_scope(
    previous_account: &LocalAccountRecord,
    account: &LocalAccountRecord,
) -> bool {
    previous_account.account.identity == account.account.identity
        && previous_account.oauth_client_kind == account.oauth_client_kind
        && previous_account.account.auth_mode == account.account.auth_mode
        && previous_account.account.source_id == account.account.source_id
        && previous_account.account.secret_refs == account.account.secret_refs
        && previous_account.account.created_at_ms == account.account.created_at_ms
        && previous_account.account.enabled == account.account.enabled
        && previous_account.recovery == account.recovery
}

fn invalid_revisions() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        "account refresh revisions are invalid",
    )
}
