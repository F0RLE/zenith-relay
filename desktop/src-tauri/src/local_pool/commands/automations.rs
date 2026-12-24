use crate::local_pool::{
    accounts::{
        pool_resources::linked_credential_facts,
        wake::{wake_member, wake_quota_reader},
    },
    error::{CommandError, ErrorCode, LocalPoolError, Result},
    models::LocalAccountRecord,
    state::{DesktopState, WakeTaskEdit},
    store::LocalPoolStore,
};
use std::collections::BTreeSet;
use tauri::State;
use uuid::Uuid;
use zenith_relay_core::{
    automations::{AccountSelector, WakeModelPolicy, WakeTask, WakeTaskSettings, WakeTrigger},
    unix_time_ms as current_time_ms,
};

type CommandResult<T> = std::result::Result<T, CommandError>;

#[tauri::command]
pub async fn create_quota_wake_automation(
    input: WakeTaskSettings,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    apply_task_edit(&state, |store, tasks| {
        let now_ms = current_time_ms();
        let task = build_task(
            format!("wake_{}", Uuid::new_v4().simple()),
            input,
            now_ms,
            now_ms,
        )?;
        validate_automation_targets(&task, store)?;
        tasks.push(task.clone());
        Ok(Some(WakeTaskEdit {
            saved_task: Some(task),
            cancel_pending_for: None,
        }))
    })
    .await
}

#[tauri::command]
pub async fn update_quota_wake_automation(
    task_id: String,
    input: WakeTaskSettings,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    apply_task_edit(&state, |store, tasks| {
        let index = task_index(tasks, &task_id)?;
        let task = &mut tasks[index];
        let updated = build_task(
            task.id.clone(),
            input,
            task.created_at_ms,
            current_time_ms(),
        )?;
        validate_automation_targets(&updated, store)?;
        *task = updated.clone();
        Ok(Some(WakeTaskEdit {
            saved_task: Some(updated),
            cancel_pending_for: Some(task_id),
        }))
    })
    .await
}

#[tauri::command]
pub async fn set_quota_wake_automation_enabled(
    task_id: String,
    enabled: bool,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    apply_task_edit(&state, |_, tasks| {
        let index = task_index(tasks, &task_id)?;
        let task = &mut tasks[index];
        if task.enabled == enabled {
            return Ok(None);
        }
        task.enabled = enabled;
        task.updated_at_ms = current_time_ms();
        Ok(Some(WakeTaskEdit {
            saved_task: Some(task.clone()),
            cancel_pending_for: (!enabled).then_some(task_id),
        }))
    })
    .await
}

#[tauri::command]
pub async fn delete_quota_wake_automation(
    task_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    apply_task_edit(&state, |_, tasks| {
        let index = task_index(tasks, &task_id)?;
        tasks.remove(index);
        Ok(Some(WakeTaskEdit {
            saved_task: None,
            cancel_pending_for: Some(task_id),
        }))
    })
    .await
}

async fn apply_task_edit(
    state: &DesktopState,
    edit: impl FnOnce(&LocalPoolStore, &mut Vec<WakeTask>) -> Result<Option<WakeTaskEdit>>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    if let Some(edit) = state.edit_wake_tasks(edit)? {
        if let Some(task) = edit.saved_task {
            schedule_countdown_refresh(&task, state)?;
        }
        crate::local_pool::runtime::refresh_spending_policy(state).await?;
    }
    Ok(())
}

fn task_index(tasks: &[WakeTask], task_id: &str) -> Result<usize> {
    tasks
        .iter()
        .position(|task| task.id == task_id)
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "automation not found"))
}

fn build_task(
    id: String,
    input: WakeTaskSettings,
    created_at_ms: u64,
    updated_at_ms: u64,
) -> Result<WakeTask> {
    input
        .into_task(id, created_at_ms, updated_at_ms)
        .map_err(|_| {
            LocalPoolError::new(ErrorCode::InvalidState, "automation settings are invalid")
        })
}

fn validate_automation_targets(task: &WakeTask, store: &LocalPoolStore) -> Result<()> {
    let selected = selected_automation_accounts(task, store)?;
    let WakeModelPolicy::Explicit(model) = &task.model_policy else {
        return Ok(());
    };
    let supports_model =
        |account: &LocalAccountRecord| account.wake_model_inventory().supports(model);
    let valid = match &task.account_selector {
        AccountSelector::AllEligible => selected.into_iter().any(supports_model),
        AccountSelector::AccountIds(_) | AccountSelector::Tags(_) => {
            !selected.is_empty() && selected.into_iter().all(supports_model)
        }
    };
    if !valid {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "explicit wake model is unavailable for the selected accounts",
        ));
    }
    Ok(())
}

fn selected_automation_accounts<'a>(
    task: &WakeTask,
    store: &'a LocalPoolStore,
) -> Result<Vec<&'a LocalAccountRecord>> {
    let mut selected = match &task.account_selector {
        AccountSelector::AccountIds(account_ids) => account_ids
            .iter()
            .map(|account_id| {
                store.account(account_id).ok_or_else(|| {
                    LocalPoolError::new(
                        ErrorCode::InvalidState,
                        "automation contains an unknown account",
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?,
        selector => store
            .accounts()
            .iter()
            .filter(|account| selector.matches(&account.account))
            .collect(),
    };
    selected.retain(|account| account.account.enabled && !account.account.draining);
    Ok(selected)
}

fn schedule_countdown_refresh(task: &WakeTask, state: &DesktopState) -> Result<()> {
    if !task.enabled || !matches!(task.trigger, WakeTrigger::QuotaFull | WakeTrigger::Weekly) {
        return Ok(());
    }
    // Verify current provider evidence through the existing single-flight
    // owner, instead of waiting for the next routine read or spending quota
    // from a stale saved snapshot. Provider backoff remains authoritative.
    let now_ms = current_time_ms();
    let readers: BTreeSet<_> = {
        let store = state.store()?;
        if task.trigger == WakeTrigger::Weekly {
            use crate::local_pool::accounts::pool_resources::weekly_reset_targets;
            use zenith_relay_core::automations::reset_resources::rule_matches;

            let credentials = state.cached_account_credential_facts(store.accounts())?;
            weekly_reset_targets(store.gateway(), store.accounts(), &credentials)
                .filter(|target| rule_matches(task, target.reader, target.selected))
                .map(|target| target.reader.account.id.clone())
                .collect()
        } else {
            let members: Vec<_> = selected_automation_accounts(task, &store)?
                .into_iter()
                .filter(|record| {
                    store
                        .gateway()
                        .account_route_is_selected(&record.account.id)
                })
                .filter_map(|record| wake_member(&store, &record.account.id))
                .collect();
            let credentials = linked_credential_facts(
                state,
                &store,
                members
                    .iter()
                    .map(|member| member.account.id.as_str())
                    .filter(|id| store.gateway().account_route_group(id).is_some()),
            )?;
            members
                .into_iter()
                .filter_map(|member| {
                    wake_quota_reader(&store, member, &credentials, now_ms)
                        .map(|reader| reader.account.id.clone())
                })
                .collect()
        }
    };
    for reader in readers {
        state.sync_account_quota_refresh(&reader, now_ms)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
