use super::{current_time_ms, quota_references, spending};
use crate::local_pool::{
    error::Result,
    models::{GatewaySettings, LocalAccountRecord},
    state::{AccountCredentialFacts, DesktopState},
    store::LocalPoolStore,
};
use std::collections::HashMap;
use zenith_relay_core::{AccountSchedulingResources, GatewayRuntime, automations::WakeTask};

pub(super) fn project_account_scheduling_resources(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    wake_tasks: &[WakeTask],
    credentials: Option<&HashMap<String, Option<AccountCredentialFacts>>>,
    now_ms: u64,
) -> AccountSchedulingResources {
    let mut resources = AccountSchedulingResources {
        quota_limits: accounts
            .iter()
            .filter(|account| !account.quota_limits.is_unlimited())
            .map(|account| (account.account.id.clone(), account.quota_limits))
            .collect(),
        spend_deadlines: spending::account_spend_deadlines(accounts, now_ms),
        ..Default::default()
    };
    let Some(credentials) = credentials else {
        // Stored subscription dates do not depend on credential availability.
        return resources;
    };
    resources.quota_references =
        quota_references::account_quota_references(settings, accounts, credentials, now_ms);
    resources.linked_quota_limit_readers =
        quota_references::account_quota_limit_references(settings, accounts, credentials, now_ms);
    resources.siwc_without_plan =
        quota_references::siwc_accounts_without_plan(settings, accounts, credentials);
    spending::inherit_linked_deadlines(
        &mut resources.spend_deadlines,
        accounts,
        &resources.quota_references,
    );
    spending::apply_reset_budgets(
        &mut resources.spend_deadlines,
        settings,
        accounts,
        wake_tasks,
        credentials,
        now_ms,
    );
    resources
}

pub(in crate::local_pool) fn sync_account_scheduling_resources(
    state: &DesktopState,
    runtime: &GatewayRuntime,
    store: &LocalPoolStore,
) -> Result<()> {
    let credentials = state.cached_account_credential_facts(store.accounts());
    runtime.set_account_scheduling_resources(project_account_scheduling_resources(
        store.gateway(),
        store.accounts(),
        &store.automations().tasks,
        credentials.as_ref().ok(),
        current_time_ms(),
    ));
    credentials.map(|_| ())
}
