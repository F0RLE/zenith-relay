use super::{SetAccountProxyInput, UpdateAccountInput};
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult};
use crate::local_pool::models::LocalAccountRecord;
use crate::local_pool::runtime::{
    current_time_ms, fence_runtime_candidates, queue_active_client_catalog_refresh,
    restart_or_rollback, runtime_account_policy, sync_account_scheduling_resources,
};
use crate::local_pool::state::DesktopState;
use crate::local_pool::store::LocalPoolStore;
use std::collections::BTreeMap;
use tauri::State;
use zenith_relay_core::pricing::{PoolSaleDiscounts, SalePriceTier, TokenPrice, TokenRateSet};
use zenith_relay_core::{pool_catalog_visibility_changed, pool_dispatch_permission_changed};

mod policy;
use policy::{AccountPolicy, validate_account_record};

type CommandResult<T> = std::result::Result<T, CommandError>;

#[tauri::command]
pub async fn local_account_price_reference(
    account_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<BTreeMap<String, TokenPrice>> {
    let store = state.store()?;
    let account = stored_account(&store, &account_id)?;
    let catalog = state.pricing_catalog();
    let family = account.provider_family.as_deref().unwrap_or("openai");
    Ok(account
        .pool_models(store.gateway().codex_text_models_enabled)
        .chain(account.allowed_models.iter().map(String::as_str))
        .chain(account.excluded_models.iter().map(String::as_str))
        .filter_map(|model| {
            Some((
                zenith_relay_core::model_id_key(model),
                catalog.resolve_account(model, Some(family)).quote?,
            ))
        })
        .collect())
}

#[tauri::command]
pub async fn set_local_pool_sale_discounts(
    expected: PoolSaleDiscounts,
    discounts: PoolSaleDiscounts,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    if !discounts.is_valid() {
        return Err(LocalPoolError::invalid_state("invalid selling discount").into());
    }
    let _mutation = state.setup_guard().await;
    let mut store = state.store()?;
    let mut settings = store.gateway().clone();
    if settings.account_sale_discounts != expected {
        return Err(LocalPoolError::new(ErrorCode::Conflict, "selling discount changed").into());
    }
    settings.account_sale_discounts = discounts;
    store.replace_gateway(settings)?;
    Ok(())
}

#[tauri::command]
pub async fn local_model_sale_quotes(
    model: String,
    state: State<'_, DesktopState>,
) -> CommandResult<BTreeMap<String, TokenRateSet>> {
    if !zenith_relay_core::is_valid_model_id(&model) || model.contains('*') {
        return Err(LocalPoolError::invalid_state("invalid model identifier").into());
    }
    let store = state.store()?;
    let catalog = state.pricing_catalog();
    let settings = store.gateway();
    let key = zenith_relay_core::model_id_key(&model);
    Ok(store
        .accounts()
        .iter()
        .filter(|account| {
            account.account.in_pool
                && account.account.enabled
                && !account.account.draining
                && account
                    .pool_models(settings.codex_text_models_enabled)
                    .any(|id| zenith_relay_core::model_id_key(id) == key)
        })
        .map(|account| {
            let family = account.provider_family.as_deref().unwrap_or("openai");
            let reference = catalog.resolve_account(&model, Some(family)).quote;
            let rates = account.sale_pricing.rates(
                &settings.account_sale_discounts,
                &model,
                reference,
                SalePriceTier::Standard,
                0,
            );
            (account.account.id.clone(), rates)
        })
        .collect())
}

#[tauri::command]
pub async fn update_local_account(
    input: UpdateAccountInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let account_id = input.account_id.clone();
    edit_account_policy(&state, &account_id, PolicyEdit::Details(input)).await?;
    Ok(())
}

#[tauri::command]
pub async fn set_local_account_proxy(
    input: SetAccountProxyInput,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let proxy_update = input;
    let _mutation = state.setup_guard().await;
    crate::local_pool::commands::proxies::set_account_proxy_inner(
        proxy_update.account_id,
        proxy_update.proxy_url,
        proxy_update.bypass_common_proxy,
        &state,
    )
    .await?;
    Ok(())
}

#[tauri::command]
pub async fn set_local_account_enabled(
    account_id: String,
    enabled: bool,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    edit_account_policy(&state, &account_id, PolicyEdit::Enabled(enabled)).await?;
    Ok(())
}

enum PolicyEdit {
    Details(UpdateAccountInput),
    Enabled(bool),
}

async fn edit_account_policy(
    state: &DesktopState,
    account_id: &str,
    edit: PolicyEdit,
) -> LocalResult<()> {
    let mutation = state.setup_guard().await;
    let (previous, requested, in_pool) = {
        let mut account = stored_account(&*state.store()?, account_id)?.clone();
        let previous = AccountPolicy::read(&account);
        let mut requested = previous.clone();
        let validate = match edit {
            PolicyEdit::Details(input) => {
                requested.apply_update(input)?;
                true
            }
            PolicyEdit::Enabled(enabled) => {
                if requested.enabled == enabled {
                    return Ok(());
                }
                requested.enabled = enabled;
                enabled
            }
        };
        if validate {
            requested.apply_to(&mut account);
            validate_account_record(&account)?;
        }
        (previous, requested, account.account.in_pool)
    };
    if previous == requested {
        return Ok(());
    }
    let before = previous.pool_access(in_pool);
    let after = requested.pool_access(in_pool);
    let supply_changed =
        in_pool && (before.enabled != after.enabled || before.draining != after.draining);
    let catalog_changed = pool_catalog_visibility_changed(before, after);
    let runtime = state.gateway.runtime().await;
    let _dispatch_fences = if pool_dispatch_permission_changed(before, after) {
        fence_runtime_candidates(runtime.as_deref(), &[account_id.to_owned()], &[])
    } else {
        Vec::new()
    };
    let now_ms = current_time_ms();
    let updated_in_place = {
        let mut store = state.store()?;
        write_account_policy(&mut store, account_id, &requested)?;
        runtime.as_deref().is_none_or(|runtime| {
            store.account(account_id).is_some_and(|account| {
                runtime.update_account_policy(
                    account_id,
                    runtime_account_policy(state, account, now_ms),
                )
            }) && (!supply_changed
                || sync_account_scheduling_resources(state, runtime, &store).is_ok())
        })
    };
    if !updated_in_place {
        restart_or_rollback(state, || {
            write_account_policy(&mut *state.store()?, account_id, &previous)
        })
        .await?;
    }
    state.sync_account_quota_refresh(account_id, now_ms)?;
    drop(mutation);
    if updated_in_place && catalog_changed {
        queue_active_client_catalog_refresh(state);
    }
    Ok(())
}

fn stored_account<'a>(
    store: &'a LocalPoolStore,
    account_id: &str,
) -> LocalResult<&'a LocalAccountRecord> {
    store
        .account(account_id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))
}

fn write_account_policy(
    store: &mut LocalPoolStore,
    account_id: &str,
    policy: &AccountPolicy,
) -> LocalResult<()> {
    let mut account = stored_account(store, account_id)?.clone();
    policy.apply_to(&mut account);
    store.upsert_account(account)
}

#[cfg(test)]
mod tests;
