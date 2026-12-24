mod account_trash;
pub(in crate::local_pool) mod gateway_keys;
mod persistence;
mod records;
mod refresh;
mod refresh_revisions;
mod retired_accounts;
mod source_refresh;
pub(crate) use source_refresh::SourceRefreshFence;
use source_refresh::{STATE_SOURCE_REVISIONS, SourceRefreshRevisions};
pub mod secret_store;
pub mod telemetry_db;
pub(crate) mod vault;

use self::telemetry_db::TelemetryDb;
use crate::{
    local_pool::{
        error::{ErrorCode, LocalPoolError, Result},
        models::{
            AutomationRecords, GatewaySettings, LocalAccountRecord, LocalGatewayKeyRecord,
            MAX_LOCAL_ACCOUNTS, ProviderSourceRecord, TrashedLocalAccount,
        },
    },
    storage_paths::StoragePaths,
};
pub(crate) use persistence::migrate_database_layout;
use persistence::serialize_state;
pub(in crate::local_pool) use records::PoolMembershipPatch;
pub(crate) use refresh::{AccountRefreshFence, AppliedAccountRefresh};
use refresh::{RefreshRevisions, STATE_REFRESH_REVISIONS};
use std::{path::PathBuf, sync::Arc};
use zenith_relay_core::PoolRoutingPolicy;
use zenith_relay_core::automations::WakeExecutionPolicy;

const STATE_GATEWAY: &str = "gateway";
const STATE_SOURCES: &str = "sources";
const STATE_ACCOUNTS: &str = "accounts";
const STATE_ACCOUNT_TRASH: &str = "account_trash";
const STATE_KEYS: &str = "keys";
const STATE_AUTOMATIONS: &str = "automations";
const STATE_ACCOUNT_MOVE: &str = "account_move";
const LEGACY_STATE_FILES: [&str; 7] = [
    "metadata.json",
    "settings.json",
    "connections.json",
    "accounts.json",
    "pool-keys.json",
    "automations.json",
    retired_accounts::LEGACY_TARGET_FILE,
];
const MAX_LEGACY_JSON_BYTES: u64 = 16 * 1024 * 1024;
const SQLITE_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

pub struct LocalPoolStore {
    database: Arc<TelemetryDb>,
    gateway: GatewaySettings,
    sources: Vec<ProviderSourceRecord>,
    accounts: Vec<LocalAccountRecord>,
    account_trash: Vec<TrashedLocalAccount>,
    keys: Vec<LocalGatewayKeyRecord>,
    automations: AutomationRecords,
    pub(in crate::local_pool) account_move: Option<super::account_move::Job>,
    refresh_revisions: RefreshRevisions,
    source_refresh_revisions: SourceRefreshRevisions,
    refresh_changed: tokio::sync::watch::Sender<u64>,
}

impl LocalPoolStore {
    pub fn open(app_root: PathBuf) -> Result<Self> {
        persistence::migrate_database_layout(&app_root)?;
        let paths = StoragePaths::from_root(&app_root);
        let root = paths.data_root();
        let database = Arc::new(TelemetryDb::open(&paths.database_file())?);
        let state = persistence::load_or_initialize_state(&root, &database)?;
        let mut gateway = state.gateway;
        gateway
            .validate()
            .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
        let mut sources = state.sources;
        for source in &mut sources {
            source.normalize();
            source
                .validate_price_overrides()
                .map_err(|message| LocalPoolError::new(ErrorCode::RecoveryRequired, message))?;
        }
        let mut accounts = state.accounts;
        let mut account_trash = state.account_trash;
        account_trash::validate_inventory(&accounts, &account_trash)?;
        account_trash::initialize_trash_ids(&database, &mut account_trash)?;
        retired_accounts::migrate(&database, &mut accounts)?;
        upgrade_saved_gateway(&database, &mut gateway, &sources, &accounts, &account_trash)?;

        let mut automations = state.automations;
        let mut automation_policy_changed = false;
        for task in &mut automations.tasks {
            if task.execution_policy == WakeExecutionPolicy::RequireConfirmation {
                task.execution_policy = WakeExecutionPolicy::Automatic;
                automations
                    .state
                    .clear_task_confirmation_requirement(&task.id);
                automation_policy_changed = true;
            }
        }
        if automation_policy_changed {
            database.replace_state_json(&[(
                STATE_AUTOMATIONS,
                persistence::serialize_state(&automations)?,
            )])?;
        }
        if accounts.len() > MAX_LOCAL_ACCOUNTS {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!("local account count exceeds the supported limit of {MAX_LOCAL_ACCOUNTS}"),
            ));
        }
        let mut cleared_false_blocks = false;
        for account in &mut accounts {
            if zenith_relay_core::accounts::clear_false_upstream_block(
                &mut account.account.health,
                &mut account.account.last_error_code,
            ) || zenith_relay_core::accounts::repair_model_discovery_block(
                account.account.auth_state,
                &mut account.account.health,
                account.account.last_error_code.as_deref(),
            ) {
                cleared_false_blocks = true;
            }
        }
        if cleared_false_blocks {
            database.replace_state_json(&[(
                STATE_ACCOUNTS,
                persistence::serialize_state(&accounts)?,
            )])?;
        }
        let refresh_revisions = match state.refresh_revisions {
            Some(revisions) => {
                revisions.validate(&accounts)?;
                revisions
            }
            None => {
                let revisions = RefreshRevisions::initialize(&accounts)?;
                database.replace_state_json(&[(
                    STATE_REFRESH_REVISIONS,
                    persistence::serialize_state(&revisions)?,
                )])?;
                revisions
            }
        };
        let source_refresh_revisions = match state.source_refresh_revisions {
            Some(revisions) => {
                revisions.validate(&sources)?;
                revisions
            }
            None => {
                let revisions = SourceRefreshRevisions::default().with_sources(&[], &sources)?;
                database.replace_state_json(&[(
                    STATE_SOURCE_REVISIONS,
                    persistence::serialize_state(&revisions)?,
                )])?;
                revisions
            }
        };
        persistence::cleanup_legacy_state_files(&root)?;
        let account_move = database
            .state_json(STATE_ACCOUNT_MOVE)?
            .map(|saved| serde_json::from_str::<Option<super::account_move::Job>>(&saved))
            .transpose()
            .map_err(|_| LocalPoolError::invalid_state("Invalid saved account move"))?
            .flatten();
        if let Some(job) = &account_move {
            job.validate_inventory(&accounts)?;
        }
        Ok(Self {
            database,
            gateway,
            sources,
            accounts,
            account_trash,
            keys: state.keys,
            automations,
            account_move,
            refresh_revisions,
            source_refresh_revisions,
            refresh_changed: tokio::sync::watch::channel(0).0,
        })
    }

    pub fn database(&self) -> Arc<TelemetryDb> {
        self.database.clone()
    }

    pub fn gateway(&self) -> &GatewaySettings {
        &self.gateway
    }

    pub fn sources(&self) -> &[ProviderSourceRecord] {
        &self.sources
    }

    pub fn keys(&self) -> &[LocalGatewayKeyRecord] {
        &self.keys
    }

    pub fn accounts(&self) -> &[LocalAccountRecord] {
        &self.accounts
    }

    pub fn automations(&self) -> &AutomationRecords {
        &self.automations
    }

    pub fn source(&self, source_id: &str) -> Option<&ProviderSourceRecord> {
        self.sources.iter().find(|source| source.id == source_id)
    }

    pub fn key(&self, gateway_key_id: &str) -> Option<&LocalGatewayKeyRecord> {
        self.keys.iter().find(|key| key.id == gateway_key_id)
    }

    pub fn account(&self, account_id: &str) -> Option<&LocalAccountRecord> {
        self.accounts
            .iter()
            .find(|account| account.account.id == account_id)
    }

    pub fn update_client_auth_observation(
        &mut self,
        account_id: &str,
        status: Option<String>,
        login_redirect_at_ms: Option<u64>,
    ) -> Result<bool> {
        let Some(stored_account) = self.account(account_id).cloned() else {
            return Ok(false);
        };
        if stored_account.client_auth_status == status
            && stored_account.last_client_login_redirect_at_ms == login_redirect_at_ms
        {
            return Ok(false);
        }
        let mut updated_account = stored_account;
        updated_account.client_auth_status = status;
        updated_account.last_client_login_redirect_at_ms = login_redirect_at_ms;
        self.upsert_account(updated_account)?;
        Ok(true)
    }
}

fn upgrade_saved_gateway(
    database: &TelemetryDb,
    gateway: &mut GatewaySettings,
    sources: &[ProviderSourceRecord],
    accounts: &[LocalAccountRecord],
    trash: &[TrashedLocalAccount],
) -> Result<()> {
    // Rewrite obsolete fields and mode aliases without changing active controls.
    let normalize_saved_fields = database
        .state_json(STATE_GATEWAY)?
        .and_then(|gateway_state_text| {
            serde_json::from_str::<serde_json::Value>(&gateway_state_text).ok()
        })
        .is_some_and(|gateway_state_json| {
            gateway_state_json
                .as_object()
                .is_some_and(|gateway_state_fields| {
                    [
                        "cooldownAfterFailures",
                        "keepLastCandidateAvailable",
                        "routingStrategy",
                        "subscriptionPlanOrder",
                        "requestTimezone",
                        "chatgptInterfaceQuotaReserveBasisPoints",
                    ]
                    .iter()
                    .any(|key| gateway_state_fields.contains_key(*key))
                        || gateway_state_fields
                            .get("poolRouting")
                            .and_then(|policy| policy.get("mode"))
                            .and_then(serde_json::Value::as_str)
                            == Some("in_order")
                })
        });
    let upgrade_policy = !gateway
        .pool_routing
        .as_ref()
        .is_some_and(PoolRoutingPolicy::is_current_rotation);
    if upgrade_policy {
        let policy = gateway.pool_routing_for(sources, accounts);
        policy
            .validate_activation()
            .map_err(|message| LocalPoolError::new(ErrorCode::RecoveryRequired, message))?;
        gateway.pool_routing = Some(policy);
    }
    // Desktop no longer offers an opt-out. Upgrade old profiles before runtime startup.
    let restore_model_guard = !gateway.request_policy.block_degraded_routes_enabled;
    gateway.request_policy.block_degraded_routes_enabled = true;
    let resumed_measurements = gateway
        .weekly_capacity_coverage
        .resume_legacy_measurements(zenith_relay_core::unix_time_ms());
    let migrated_cards = gateway.migrate_account_cards(accounts, trash);
    if upgrade_policy
        || normalize_saved_fields
        || restore_model_guard
        || resumed_measurements
        || migrated_cards
    {
        database.replace_state_json(&[(STATE_GATEWAY, serialize_state(gateway)?)])?;
    }
    Ok(())
}

/// Prepares the dedicated SQLite directory before any code opens the database.
/// This also lets startup validate a database-layout conflict before it changes
/// credentials or other durable state.
#[cfg(test)]
mod tests;
