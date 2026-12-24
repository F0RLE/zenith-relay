use super::{current_time_ms, quota_references, spending};
use crate::local_pool::{
    accounts::pool_resources::weekly_reset_targets,
    error::Result,
    models::{GatewaySettings, LocalAccountRecord, ProviderSourceRecord},
    state::{AccountCredentialFacts, DesktopState},
    store::LocalPoolStore,
};
use std::collections::HashMap;
use zenith_relay_core::{
    AccountPoolCatalog, AccountSchedulingResources, GatewayRuntime, ModelRules,
    automations::{WakeTask, reset_resources},
};

/// The live scheduler owns model inventory for existing executors, even while
/// reauthentication disables them. Only missing executors need a saved catalog.
pub(super) fn project_account_supply(
    resources: &mut AccountSchedulingResources,
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    has_executor: impl Fn(&str) -> bool,
) {
    for row in accounts {
        let account = &row.account;
        if !account.in_pool
            || !account.enabled
            || account.draining
            || row.recovery.is_some()
            || !settings.account_route_is_selected(&account.id)
        {
            continue;
        }
        if has_executor(&account.id) {
            resources.configured_accounts.insert(account.id.clone());
            continue;
        }
        resources.guard_unavailable_account(
            &account.id,
            &account.source_id,
            AccountPoolCatalog::new(
                row.effective_models(),
                row.oauth_client_kind.unwrap_or_default(),
                account.subscription.plan_type.as_deref(),
                settings.codex_text_models_enabled,
            ),
            ModelRules::from_allow_deny(&row.allowed_models, &row.excluded_models),
        );
    }
}

pub(super) fn project_subscription_supply(
    resources: &mut AccountSchedulingResources,
    sources: &[ProviderSourceRecord],
    has_executor: impl Fn(&str) -> bool,
) {
    for source in sources {
        if !source.in_pool || !source.enabled || source.draining || !source.personal_subscription()
        {
            continue;
        }
        resources.configured_accounts.insert(source.id.clone());
        if !has_executor(&source.id)
            && let Some(access) = source.key_access
        {
            let bindings = source.effective_protocol_bindings().unwrap_or_default();
            resources.guard_unavailable_subscription(
                &source.id,
                access,
                &source.models,
                &bindings,
                ModelRules::from_allow_deny(&source.allowed_models, &source.excluded_models),
            );
        }
    }
}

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
    quota_references::project_linked_quota_references(
        &mut resources,
        settings,
        accounts,
        credentials,
        now_ms,
    );
    if !wake_tasks.is_empty() && !resources.spend_deadlines.is_empty() {
        reset_resources::apply_reset_budgets(
            &mut resources.spend_deadlines,
            weekly_reset_targets(settings, accounts, credentials),
            wake_tasks,
            now_ms,
            |selected| Some(selected.account.id.as_str()),
        );
    }
    resources
}

pub(in crate::local_pool) fn sync_account_scheduling_resources(
    state: &DesktopState,
    runtime: &GatewayRuntime,
    store: &LocalPoolStore,
) -> Result<()> {
    let credentials = state.cached_account_credential_facts(store.accounts());
    let now = current_time_ms();
    let mut resources = project_account_scheduling_resources(
        store.gateway(),
        store.accounts(),
        &store.automations().tasks,
        credentials.as_ref().ok(),
        now,
    );
    project_account_supply(&mut resources, store.gateway(), store.accounts(), |id| {
        runtime.account_candidate_is_active(id)
    });
    project_subscription_supply(&mut resources, store.sources(), |id| {
        runtime.has_configured_source_route(id)
    });
    runtime.set_account_scheduling_resources(resources);
    credentials.map(|_| ())
}
