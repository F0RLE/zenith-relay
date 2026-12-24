use super::{AccountCredentialFacts, CachedAccountCredential, DesktopState};
use crate::local_pool::{
    error::Result,
    host::GatewaySnapshot,
    models::{AutomationRecords, GatewaySettings, LocalAccountRecord, ProviderSourceRecord},
    source_connection::{RuntimeKey, runtime_key},
    store::{
        gateway_keys::{LoadedGatewayKey, ManagedGatewayKey},
        secret_store,
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use zenith_relay_core::error_codes;
use zenith_relay_core::{
    automations::WakeTask,
    protocol::{AccountRefreshState, RefreshStatus, SourceRefreshState},
    scheduler::refresh::RefreshKind,
};

pub(in crate::local_pool) struct LocalRuntimeInputs {
    pub gateway: GatewaySettings,
    pub gateway_keys: Vec<LoadedGatewayKey>,
    pub sources: Vec<ProviderSourceRecord>,
    pub accounts: Vec<LocalAccountRecord>,
    pub wake_tasks: Vec<WakeTask>,
    pub source_api_keys: BTreeMap<String, Option<RuntimeKey>>,
    pub account_credentials: HashMap<String, Option<Arc<CachedAccountCredential>>>,
}

pub(crate) struct SourceRefreshSnapshot {
    pub revision: u64,
    pub stats: Option<zenith_relay_core::SourceProviderStats>,
    pub state: SourceRefreshState,
}

/// UI projection inputs. Source keys are presence checks, not decrypted copies.
pub(crate) struct SnapshotInputs {
    pub store_lock_wait: Duration,
    pub weekly_capacity_revision: u64,
    pub gateway: GatewaySettings,
    pub sources: Vec<ProviderSourceRecord>,
    pub accounts: Vec<LocalAccountRecord>,
    pub automations: AutomationRecords,
    pub warnings: Vec<String>,
    pub host: GatewaySnapshot,
    pub source_secret_available: BTreeMap<String, bool>,
    pub source_refresh: BTreeMap<String, SourceRefreshSnapshot>,
    pub account_refresh: BTreeMap<String, AccountRefreshState>,
    pub account_facts: HashMap<String, Option<AccountCredentialFacts>>,
}

struct SnapshotBase {
    store_lock_wait: Duration,
    weekly_capacity_revision: u64,
    gateway: GatewaySettings,
    sources: Vec<ProviderSourceRecord>,
    source_refresh: BTreeMap<String, SourceRefreshSnapshot>,
    account_refresh: BTreeMap<String, AccountRefreshState>,
    accounts: Vec<LocalAccountRecord>,
    automations: AutomationRecords,
    warnings: Vec<String>,
}

impl DesktopState {
    pub(in crate::local_pool) fn runtime_inputs(&self) -> Result<LocalRuntimeInputs> {
        let (gateway, sources, accounts, wake_tasks) = {
            let store = self.store()?;
            (
                store.gateway().clone(),
                store.sources().to_vec(),
                store.accounts().to_vec(),
                store.automations().tasks.clone(),
            )
        };
        let gateway_keys = ManagedGatewayKey::for_bind_scope(gateway.bind_scope)
            .map(|kind| kind.ensure(self))
            .collect::<Result<_>>()?;
        let source_api_keys = sources
            .iter()
            .map(|source| runtime_key(source).map(|key| (source.id.clone(), key)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let account_credentials = self.cached_account_credentials(&accounts)?;
        Ok(LocalRuntimeInputs {
            gateway,
            gateway_keys,
            sources,
            accounts,
            wake_tasks,
            source_api_keys,
            account_credentials,
        })
    }

    #[cfg(test)]
    pub(crate) async fn snapshot_inputs(&self) -> Result<SnapshotInputs> {
        self.snapshot_inputs_with_stages(|_| {}).await
    }

    pub(crate) async fn snapshot_inputs_with_stages(
        &self,
        mut mark: impl FnMut(&'static str),
    ) -> Result<SnapshotInputs> {
        let SnapshotBase {
            store_lock_wait,
            weekly_capacity_revision,
            gateway,
            sources,
            source_refresh,
            account_refresh,
            accounts,
            automations,
            mut warnings,
        } = self.snapshot_base(&mut mark)?;
        mark("inputs_warnings");
        let source_secret_available = sources
            .iter()
            .map(|source| {
                secret_store::contains(&source.secret_ref)
                    .map(|present| (source.id.clone(), present))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        mark("inputs_sources");
        let account_facts = self.cached_account_credential_facts(&accounts)?;
        mark("inputs_account_facts");
        for source in &sources {
            if !source_secret_available
                .get(&source.id)
                .copied()
                .unwrap_or(false)
            {
                warnings.push(warning_code(error_codes::SOURCE_SECRET_MISSING, &source.id));
            }
        }
        for account in &accounts {
            if account_facts
                .get(&account.account.id)
                .copied()
                .flatten()
                .is_none()
            {
                warnings.push(warning_code(
                    error_codes::ACCOUNT_SECRET_MISSING,
                    &account.account.id,
                ));
            }
        }
        // Capture the listener and its routing runtime in one host read.
        let host = self.gateway.snapshot().await;
        mark("inputs_gateway");
        if gateway.enabled && host.runtime.is_none() {
            warnings.push("gateway_configured_but_not_running".to_string());
        }
        Ok(SnapshotInputs {
            store_lock_wait,
            weekly_capacity_revision,
            gateway,
            sources,
            accounts,
            automations,
            warnings,
            host,
            source_secret_available,
            source_refresh,
            account_refresh,
            account_facts,
        })
    }

    fn snapshot_base(&self, mark: &mut impl FnMut(&'static str)) -> Result<SnapshotBase> {
        let (
            gateway,
            sources,
            source_refresh,
            accounts,
            account_refresh,
            automations,
            store_lock_wait,
            weekly_capacity_revision,
        ) = {
            let lock_started = Instant::now();
            let store = self.store()?;
            let store_lock_wait = lock_started.elapsed();
            mark("inputs_store_wait");
            let source_refresh = store
                .sources()
                .iter()
                .map(|source| {
                    let fence = store.source_refresh_fence(&source.id)?;
                    let identity = fence.identity();
                    let stats = crate::local_pool::refresh::sources::cached_stats(
                        self,
                        &identity,
                        &source.base_url,
                    );
                    Ok((
                        source.id.clone(),
                        SourceRefreshSnapshot {
                            revision: fence.revision(),
                            stats,
                            state: SourceRefreshState {
                                models: RefreshStatus::from_evidence(
                                    self.refresh.freshness(&identity, RefreshKind::Models),
                                    !source.models.is_empty(),
                                ),
                                balance: RefreshStatus::from_evidence(
                                    self.refresh.freshness(&identity, RefreshKind::Balance),
                                    false,
                                ),
                            },
                        },
                    ))
                })
                .collect::<Result<_>>()?;
            let account_refresh = store
                .accounts()
                .iter()
                .map(|account_record| {
                    let identity = store
                        .account_refresh_fence(&account_record.account.id)?
                        .identity();
                    Ok((
                        account_record.account.id.clone(),
                        AccountRefreshState {
                            models: RefreshStatus::from_evidence(
                                self.refresh.freshness(&identity, RefreshKind::Models),
                                !account_record.effective_models().is_empty(),
                            ),
                            quota: RefreshStatus::from_evidence(
                                self.refresh.freshness(&identity, RefreshKind::Quota),
                                account_record.account.quota.updated_at_ms.is_some(),
                            ),
                        },
                    ))
                })
                .collect::<Result<_>>()?;
            (
                store.gateway().clone(),
                store.sources().to_vec(),
                source_refresh,
                store.accounts().to_vec(),
                account_refresh,
                store.automations().clone(),
                store_lock_wait,
                // Pair the revision with these settings. A newer revision must
                // not cache a report built with the previous coverage.
                self.telemetry.weekly_capacity_revision(),
            )
        };
        mark("inputs_store_read");
        let mut warnings = Vec::new();
        if self.failed_usage_writes.load(Ordering::Relaxed) > 0 {
            warnings.push(error_codes::USAGE_PERSISTENCE_FAILED.to_string());
        }
        if self.failed_affinity_writes.load(Ordering::Relaxed) > 0 {
            warnings.push(error_codes::RESPONSE_AFFINITY_PERSISTENCE_FAILED.to_string());
        }
        warnings.extend(self.catalog_refresh_warnings());
        Ok(SnapshotBase {
            store_lock_wait,
            weekly_capacity_revision,
            gateway,
            sources,
            source_refresh,
            accounts,
            account_refresh,
            automations,
            warnings,
        })
    }
}

fn warning_code(code: &str, identifier: &str) -> String {
    let normalized_identifier = identifier.trim();
    let redacted = if normalized_identifier.chars().count() <= 12 {
        normalized_identifier.to_string()
    } else {
        format!(
            "{}...",
            normalized_identifier.chars().take(8).collect::<String>()
        )
    };
    format!("{code}:{redacted}")
}
