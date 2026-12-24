use crate::local_pool::{
    accounts::pool_resources::linked_credential_facts,
    error::{CommandError, ErrorCode, LocalPoolError, Result},
    runtime::{current_time_ms, linked_quota_limit_readers},
    state::{AccountCredentialFacts, DesktopState},
    store::LocalPoolStore,
};
use serde::Deserialize;
use std::collections::HashMap;
use tauri::State;
use zenith_relay_core::{
    QUOTA_STALE_AFTER_MS,
    quota::{
        AccountQuotaEvidence, AccountQuotaLimitUpdateError, AccountQuotaLimits, AccountQuotaWindow,
        QuotaEditPolicy,
    },
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateAccountQuotaLimitInput {
    account_id: String,
    window: AccountQuotaWindow,
    basis_points: u16,
    expected_basis_points: u16,
    expected_quota_source_account_id: Option<String>,
}

#[tauri::command]
pub async fn update_local_account_quota_limit(
    input: UpdateAccountQuotaLimitInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let runtime = state.gateway.runtime().await;
    let mut store = state.store()?;
    let limits = write_quota_limit(&mut store, &input, current_time_ms(), |store| {
        linked_credential_facts(&state, store, [input.account_id.as_str()])
    })?;
    if let Some(runtime) = runtime {
        runtime.set_account_quota_limits(&input.account_id, limits);
    }
    Ok(())
}

fn write_quota_limit(
    store: &mut LocalPoolStore,
    input: &UpdateAccountQuotaLimitInput,
    now_ms: u64,
    read_facts: impl FnOnce(&LocalPoolStore) -> Result<HashMap<String, Option<AccountCredentialFacts>>>,
) -> Result<AccountQuotaLimits> {
    let account = store
        .account(&input.account_id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
    if !store.gateway().account_route_is_selected(&input.account_id) {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "account sign-in method changed",
        ));
    }
    let Some(limits) = account
        .quota_limits
        .checked_update(
            input.window,
            input.expected_basis_points,
            input.basis_points,
        )
        .map_err(|error| match error {
            AccountQuotaLimitUpdateError::Changed => {
                LocalPoolError::new(ErrorCode::Conflict, "account quota limit changed")
            }
            AccountQuotaLimitUpdateError::Invalid(reason) => LocalPoolError::invalid_state(reason),
        })?
    else {
        return Ok(account.quota_limits);
    };
    if QuotaEditPolicy::AllowExistingAdjustment.needs_confirmation(
        input.expected_basis_points,
        input.basis_points,
        input.expected_quota_source_account_id.is_some(),
    ) {
        let credentials = read_facts(store)?;
        let gateway = store.gateway();
        let readers =
            gateway
                .account_route_group(&input.account_id)
                .map_or_else(Vec::new, |group| {
                    linked_quota_limit_readers(
                        group,
                        account,
                        store.accounts(),
                        &credentials,
                        now_ms,
                    )
                });
        let (evidence, linked) = AccountQuotaEvidence::from_snapshot(&account.account.quota)
            .resolve_for_limits(&readers, now_ms, QUOTA_STALE_AFTER_MS);
        if linked.map(|linked| linked.source_account_id.as_str())
            != input.expected_quota_source_account_id.as_deref()
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "account quota source changed",
            ));
        }
        let plan_use_enabled = credentials
            .get(&input.account_id)
            .and_then(Option::as_ref)
            .is_some_and(|facts| facts.plan_use_enabled);
        if !account.can_set_new_quota_limit(plan_use_enabled)
            || evidence
                .confirmed_until(input.window, now_ms, QUOTA_STALE_AFTER_MS)
                .is_none()
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "refresh account quota before setting a limit",
            ));
        }
    }
    let mut record = account.clone();
    record.quota_limits = limits;
    store.upsert_account(record)?;
    Ok(limits)
}

#[cfg(test)]
mod tests;
