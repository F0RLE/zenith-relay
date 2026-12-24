use super::{AccountSelector, WakeModelInventory, WakeModelPolicy, WakeTask};
use crate::accounts::AccountRouteMethod;
use std::collections::BTreeSet;

/// Revise each changed explicit selector once, including rules that lose all targets.
pub fn prune_automation_accounts(
    tasks: &mut Vec<WakeTask>,
    removed: &BTreeSet<&str>,
    mut revise: impl FnMut(&WakeTask) -> u64,
) {
    tasks.retain_mut(|task| {
        let AccountSelector::AccountIds(ids) = &mut task.account_selector else {
            return true;
        };
        let previous_len = ids.len();
        ids.retain(|id| !removed.contains(id.as_str()));
        if ids.len() == previous_len {
            return true;
        }
        let keep = !ids.is_empty();
        task.updated_at_ms = revise(task);
        keep
    });
}

pub fn select_automation_route(
    tasks: &mut [WakeTask],
    route_ids: &[String],
    destination_id: &str,
    destination_models: &WakeModelInventory<'_>,
    next_kind: impl AccountRouteMethod,
    now_ms: u64,
) -> Result<(), &'static str> {
    let affected = |task: &WakeTask| match &task.account_selector {
        AccountSelector::AccountIds(ids) => ids
            .iter()
            .any(|id| id != destination_id && route_ids.contains(id)),
        AccountSelector::AllEligible | AccountSelector::Tags(_) => false,
    };
    // Validate the full batch before mutating any task.
    for task in tasks.iter().filter(|task| task.enabled && affected(task)) {
        if !next_kind.inherits_membership() {
            return Err(
                "This connection cannot inherit pool membership; edit or disable this account's automations before switching",
            );
        }
        if let WakeModelPolicy::Explicit(model) = &task.model_policy
            && !destination_models.supports(model)
        {
            return Err(
                "The selected route does not support an enabled automation model; edit or disable the automation first",
            );
        }
    }
    for task in tasks.iter_mut().filter(|task| affected(task)) {
        if let AccountSelector::AccountIds(ids) = &mut task.account_selector {
            ids.retain(|id| !route_ids.contains(id));
            ids.insert(destination_id.to_owned());
            task.updated_at_ms = now_ms;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
