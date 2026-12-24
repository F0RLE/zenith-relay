mod gateway;
mod membership;
mod usage;

pub(in crate::local_pool) use membership::PoolMembershipPatch;
use serde::Serialize;
use zenith_relay_core::automations::{WakeAutomationState, WakeTask};

use super::{
    LocalPoolStore, STATE_ACCOUNTS, STATE_AUTOMATIONS, STATE_GATEWAY, STATE_KEYS,
    STATE_REFRESH_REVISIONS, STATE_SOURCE_REVISIONS, STATE_SOURCES, persistence,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::{
        AutomationRecords, GatewaySettings, LocalAccountRecord, LocalGatewayKeyRecord,
        MAX_LOCAL_ACCOUNTS, ProviderSourceRecord,
    },
};

#[derive(Default)]
struct RecordUpdate<'a> {
    sources: Option<Vec<ProviderSourceRecord>>,
    accounts: Option<Vec<LocalAccountRecord>>,
    keys: Option<Vec<LocalGatewayKeyRecord>>,
    automations: Option<AutomationRecords>,
    gateway: Option<GatewaySettings>,
    deleted_account_ids: &'a [String],
    account_move: Option<Option<crate::local_pool::account_move::Job>>,
}

impl LocalPoolStore {
    pub fn replace_records(
        &mut self,
        sources: Vec<ProviderSourceRecord>,
        keys: Vec<LocalGatewayKeyRecord>,
    ) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            sources: Some(sources),
            keys: Some(keys),
            ..Default::default()
        })
    }

    pub(super) fn replace_accounts(&mut self, accounts: Vec<LocalAccountRecord>) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            accounts: Some(accounts),
            ..Default::default()
        })
    }

    pub fn replace_accounts_and_keys(
        &mut self,
        accounts: Vec<LocalAccountRecord>,
        keys: Vec<LocalGatewayKeyRecord>,
    ) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            accounts: Some(accounts),
            keys: Some(keys),
            ..Default::default()
        })
    }

    pub fn replace_automations(&mut self, automations: AutomationRecords) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            automations: Some(automations),
            ..Default::default()
        })
    }

    pub(in crate::local_pool) fn replace_wake_state(
        &mut self,
        state: &WakeAutomationState,
        tasks: Option<Vec<WakeTask>>,
    ) -> Result<()> {
        if let Some(automations) = self.updated_wake_records(state, tasks) {
            self.replace_automations(automations)?;
        }
        Ok(())
    }

    fn updated_wake_records(
        &self,
        state: &WakeAutomationState,
        tasks: Option<Vec<WakeTask>>,
    ) -> Option<AutomationRecords> {
        let saved = self.automations();
        if state == &saved.state && tasks.as_ref().is_none_or(|tasks| tasks == &saved.tasks) {
            return None;
        }
        Some(AutomationRecords {
            tasks: tasks.unwrap_or_else(|| saved.tasks.clone()),
            state: state.clone(),
            weekly_reset_fingerprints: saved.weekly_reset_fingerprints.clone(),
        })
    }

    #[cfg(test)]
    pub fn replace_account_state(
        &mut self,
        accounts: Vec<LocalAccountRecord>,
        keys: Vec<LocalGatewayKeyRecord>,
        automations: AutomationRecords,
    ) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            accounts: Some(accounts),
            keys: Some(keys),
            automations: Some(automations),
            ..Default::default()
        })
    }

    pub(in crate::local_pool) fn commit_import_routes(
        &mut self,
        gateway: GatewaySettings,
    ) -> Result<()> {
        // Import already committed each account. Persist just the routes and
        // their local card bindings, without rewriting credentials or settings.
        self.replace_inventory(RecordUpdate {
            gateway: Some(gateway),
            ..Default::default()
        })
    }

    pub fn replace_account_routes(
        &mut self,
        accounts: Vec<LocalAccountRecord>,
        gateway: GatewaySettings,
        automations: AutomationRecords,
    ) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            accounts: Some(accounts),
            automations: Some(automations),
            gateway: Some(gateway),
            ..Default::default()
        })
    }

    pub(in crate::local_pool) fn commit_account_move(
        &mut self,
        inventory: Option<(Vec<LocalAccountRecord>, GatewaySettings)>,
        job: Option<crate::local_pool::account_move::Job>,
    ) -> Result<()> {
        let (accounts, gateway) = match inventory {
            Some((accounts, gateway)) => (Some(accounts), Some(gateway)),
            None => (None, None),
        };
        self.replace_inventory(RecordUpdate {
            accounts,
            gateway,
            account_move: Some(job),
            ..Default::default()
        })
    }

    fn replace_inventory(&mut self, mut update: RecordUpdate<'_>) -> Result<()> {
        let accounts = update.accounts.as_deref().unwrap_or(&self.accounts);
        let current_gateway = update.gateway.as_ref().unwrap_or(&self.gateway);
        if !current_gateway.account_routes.is_empty()
            && (update.gateway.is_some()
                || update
                    .accounts
                    .as_ref()
                    .is_some_and(|accounts| account_ids(accounts).ne(account_ids(&self.accounts))))
        {
            update
                .gateway
                .get_or_insert_with(|| self.gateway.clone())
                .retain_account_routes(accounts);
        }
        update.gateway = update.gateway.filter(|gateway| gateway != &self.gateway);
        if let Some(gateway) = &update.gateway {
            gateway.validate().map_err(LocalPoolError::invalid_state)?;
        }
        let gateway = update.gateway.as_ref().unwrap_or(&self.gateway);
        if !gateway.account_routes.is_empty()
            && accounts.iter().any(|account| {
                account.account.in_pool && !gateway.account_route_is_selected(&account.account.id)
            })
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "Only the selected account route can participate in the pool",
            ));
        }
        if let Some(accounts) = &update.accounts {
            super::account_trash::validate_inventory(accounts, &self.account_trash)?;
            let next_move = update.account_move.as_ref().unwrap_or(&self.account_move);
            if let Some(job) = next_move {
                job.validate_inventory(accounts)?;
            }
            if accounts.len() > MAX_LOCAL_ACCOUNTS {
                return Err(LocalPoolError::new(
                    ErrorCode::InvalidState,
                    format!(
                        "local account count exceeds the supported limit of {MAX_LOCAL_ACCOUNTS}"
                    ),
                ));
            }
        }

        self.commit_record_update(update)
    }

    fn commit_record_update(&mut self, mut update: RecordUpdate<'_>) -> Result<()> {
        let inventory_changed = update
            .accounts
            .as_deref()
            .is_some_and(|accounts| account_ids(accounts).ne(account_ids(&self.accounts)));
        if inventory_changed
            || update.gateway.as_ref().is_some_and(|gateway| {
                gateway.account_routes != self.gateway.account_routes
                    || gateway.account_cards != self.gateway.account_cards
            })
        {
            let gateway = update.gateway.get_or_insert_with(|| self.gateway.clone());
            gateway.sync_account_cards(
                update.accounts.as_deref().unwrap_or(&self.accounts),
                &self.account_trash,
                &self.gateway.account_routes,
            );
        }
        let RecordUpdate {
            sources,
            accounts,
            keys,
            automations,
            gateway,
            deleted_account_ids,
            account_move,
        } = update;
        let gateway = gateway.filter(|gateway| gateway != &self.gateway);
        let sources = sources.filter(|sources| sources != &self.sources);
        let accounts = accounts.filter(|accounts| accounts != &self.accounts);
        let keys = keys.filter(|keys| keys != &self.keys);
        let automations = automations.filter(|automations| automations != &self.automations);

        let revisions =
            self.next_account_refresh_revisions(accounts.as_deref(), gateway.as_ref())?;
        let source_revisions = sources
            .as_deref()
            .map(|sources| {
                self.source_refresh_revisions
                    .with_sources(&self.sources, sources)
            })
            .transpose()?
            .filter(|revisions| revisions != &self.source_refresh_revisions);

        let mut entries = Vec::new();
        stage_entry(&mut entries, STATE_GATEWAY, gateway.as_ref())?;
        stage_entry(
            &mut entries,
            STATE_SOURCE_REVISIONS,
            source_revisions.as_ref(),
        )?;
        stage_entry(&mut entries, STATE_REFRESH_REVISIONS, revisions.as_ref())?;
        stage_entry(&mut entries, STATE_SOURCES, sources.as_ref())?;
        stage_entry(&mut entries, STATE_ACCOUNTS, accounts.as_ref())?;
        stage_entry(&mut entries, STATE_KEYS, keys.as_ref())?;
        stage_entry(&mut entries, STATE_AUTOMATIONS, automations.as_ref())?;
        stage_entry(
            &mut entries,
            super::STATE_ACCOUNT_MOVE,
            account_move.as_ref(),
        )?;
        if entries.is_empty() {
            return Ok(());
        }

        if deleted_account_ids.is_empty() {
            self.database.replace_state_json(&entries)?;
        } else if deleted_account_ids.len() == 1 {
            self.database
                .replace_state_json_and_delete_account_data(&entries, &deleted_account_ids[0])?;
        } else {
            self.database
                .replace_state_json_and_delete_accounts_data(&entries, deleted_account_ids)?;
        }

        let refresh_changed = revisions.is_some()
            || source_revisions.is_some()
            || accounts
                .as_deref()
                .is_some_and(|accounts| self.refresh_eligibility_changed(accounts))
            || gateway
                .as_ref()
                .is_some_and(|gateway| gateway.account_routes != self.gateway.account_routes);
        publish(&mut self.source_refresh_revisions, source_revisions);
        publish(&mut self.refresh_revisions, revisions);
        publish(&mut self.gateway, gateway);
        publish(&mut self.sources, sources);
        publish(&mut self.accounts, accounts);
        publish(&mut self.keys, keys);
        publish(&mut self.automations, automations);
        publish(&mut self.account_move, account_move);
        if refresh_changed {
            self.notify_refresh_changed();
        }
        Ok(())
    }
}

fn account_ids(accounts: &[LocalAccountRecord]) -> impl Iterator<Item = &str> {
    accounts.iter().map(|account| account.account.id.as_str())
}

fn stage_entry<T: Serialize>(
    entries: &mut Vec<(&'static str, String)>,
    key: &'static str,
    value: Option<&T>,
) -> Result<()> {
    if let Some(value) = value {
        entries.push((key, persistence::serialize_state(value)?));
    }
    Ok(())
}

fn publish<T>(target: &mut T, value: Option<T>) {
    if let Some(value) = value {
        *target = value;
    }
}
