use super::{
    App, Workspace,
    authority::{Authorization, SharedStore},
    authorize,
    automations::EligibleAccount,
    busy, http, invalid, not_found, now_ms, storage_error,
    store::{Account, ModelOrder, Secret, Store},
};
use crate::auth::catalog::reference::Catalogs;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
use uuid::Uuid;
use zenith_relay_core::{
    AccountPoolCatalog, CandidateHealth, CandidateQuota, CandidateRuntimeSnapshot, CandidateScope,
    GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, ModelRules, PoolRoutingPolicy,
    RuntimeCandidatePolicy, RuntimeMixedLocalKey, account_candidate_health,
    accounts::{
        AccountHealthRecovery, AccountRouteGroup, AccountRouteScope, TOKEN_REFRESH_SKEW_MS,
        TokenAuthority, TokenDispatchRevision,
        linked_quota::{shares_quota, supports_native_quota},
    },
    error_codes,
    providers::chatgpt::{
        OAuthClientKind, RuntimeChatGptAccount, RuntimeChatGptAuth,
        connector::{credentials::StoredCodexCredentials, monitoring::SubscriptionRefreshState},
    },
    providers::connectors::{AccountAction, eligible_pool_grant},
    scheduler::{QUOTA_STALE_AFTER_MS, account_member_key},
};
use zeroize::Zeroizing;

mod automations;
pub(super) mod catalog;
pub(super) mod economics;
mod member_rules;
pub(super) mod operations;
pub(super) mod sale_pricing;
pub(super) mod supply;
use operations::Change;
mod quota_limits;
mod refresh;
mod resources;
pub(super) mod rotation;
mod usage;
pub(super) use automations::{
    accounts as automation_accounts, changed as automation_changed, start as start_automations,
};
pub(super) use economics::{AccountEconomicsView, EconomicsSnapshot};
pub(super) use member_rules::read as read_member_rules;
pub(super) use quota_limits::{Controls as QuotaLimitControls, controls as quota_limit_controls};
#[cfg(test)]
pub(super) use refresh::Probe;
// The scheduler staggers initial quota and model reads by up to 30 seconds per
// revision. Allow five more seconds for publication on the paused test clock.
#[cfg(test)]
pub(super) const INITIAL_REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(35);
pub(super) use refresh::reconcile as reconcile_refresh;

const POOL_KEY: &str = "local-accounts";
const IMAGE_KEY: &str = "hosted-image-pool";
const CODEX_RESPONSES: &str = "https://chatgpt.com/backend-api/codex/responses";
const MAX_BATCH: usize = 32;

struct Live {
    runtime: Arc<GatewayRuntime>,
    router: Router,
    // Stable UI ID -> (execution credential incarnation, proxy/observation revision).
    bindings: BTreeMap<Uuid, (Uuid, Uuid)>,
    // Process-private keys scope each Hosted dispatch to exactly one grant.
    dispatch_keys: BTreeMap<Uuid, Zeroizing<String>>,
    image_key: Option<Zeroizing<String>>,
}

struct PreparedLive<'a> {
    runtime: zenith_relay_core::PreparedAccountRevision<'a>,
    bindings: BTreeMap<Uuid, (Uuid, Uuid)>,
    dispatch_keys: BTreeMap<Uuid, Zeroizing<String>>,
    image_key: Option<Zeroizing<String>>,
}

/// Unpublished runtime credentials are retired if the build or save fails.
struct StagedSlots<'a> {
    authority: &'a TokenAuthority,
    inserted: Vec<String>,
}

impl StagedSlots<'_> {
    fn commit(mut self) {
        self.inserted.clear();
    }
}

impl Drop for StagedSlots<'_> {
    fn drop(&mut self) {
        for id in &self.inserted {
            self.authority.remove(id);
        }
    }
}

pub(super) struct Pool {
    live: Mutex<Live>,
    pub auth: Authorization,
    key: Zeroizing<String>,
    supply: Option<supply::Bridge>,
    refresh: Arc<refresh::Service>,
    automations: automations::Service,
    subscription_refresh: Mutex<SubscriptionRefreshState>,
    usage: usage::Observer,
    pub(super) economics: Arc<economics::Economics>,
    pub(super) model_reference: Arc<Catalogs>,
    proxy_writes: tokio::sync::Mutex<()>,
    edits: tokio::sync::Mutex<()>,
    #[cfg(test)]
    probe_reader: Option<refresh::ProbeReader>,
    #[cfg(test)]
    subscription_reader: Option<refresh::SubscriptionReader>,
}

type MemberStatuses = HashMap<String, CandidateRuntimeSnapshot>;

impl Workspace {
    // Don't hold the credential store while projecting every model. Retry a
    // concurrent save, never combine previous readiness with new bindings.
    pub(super) fn with_member_view<T>(
        &self,
        project: impl Fn(&GatewayRuntime) -> Vec<CandidateRuntimeSnapshot>,
        read: impl FnOnce(&Store, &MemberStatuses) -> http::ResponseResult<T>,
    ) -> http::ResponseResult<T> {
        for _ in 0..3 {
            let (epoch, runtime) = {
                let store = self.store.lock().map_err(|_| storage_error())?;
                (store.inventory_epoch(), self.pool.runtime())
            };
            let members = Pool::collect_members(project(&runtime));
            let store = self.store.lock().map_err(|_| storage_error())?;
            if store.inventory_epoch() == epoch && Arc::ptr_eq(&runtime, &self.pool.runtime()) {
                return read(&store, &members);
            }
        }
        Err(changed().into())
    }
}

impl Pool {
    #[cfg(test)]
    pub fn new(store: SharedStore) -> Result<Self, &'static str> {
        Self::with_supply(store, None)
    }

    pub(super) fn with_supply(
        store: SharedStore,
        supply: Option<supply::Bridge>,
    ) -> Result<Self, &'static str> {
        let refresh = refresh::Service::with_cache_policy(Default::default(), |_| false)?;
        let shared = store.clone();
        let store = store
            .lock()
            .map_err(|_| "local account storage is unavailable")?;
        let auth = Authorization::new(shared, store.auth)?;
        let model_reference = Arc::new(Catalogs::open(store.directory()));
        let economics = Arc::new(economics::Economics::open(
            &store,
            model_reference.pricing.clone(),
        ));
        let usage = usage::Observer::new(economics.clone());
        let key = if supply.as_ref().is_some_and(supply::Bridge::is_server) {
            // No owner /local-pool route on a server. Never issue a reusable file key.
            Zeroizing::new(format!(
                "{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ))
        } else {
            store.pool_key()?
        };
        let catalog = LiveCatalog {
            order: &store.model_order,
            reference: &model_reference,
            routes: &store.routes,
        };
        let (draft, staged) = PreparedLive::build(
            &auth,
            &key,
            accounts_for_runtime(&store.accounts, store.auth),
            None,
            &usage,
            catalog,
            supply.is_some(),
        )?;
        let live = draft.publish(&refresh, &store.model_order);
        resources::publish(&live.runtime, &store);
        rotation::publish(&live.runtime, runtime_rotation(&store)?);
        staged.commit();
        Ok(Self {
            live: Mutex::new(live),
            auth,
            key,
            supply,
            refresh,
            usage,
            economics,
            model_reference,
            automations: Default::default(),
            subscription_refresh: Mutex::default(),
            proxy_writes: tokio::sync::Mutex::default(),
            edits: tokio::sync::Mutex::default(),
            #[cfg(test)]
            probe_reader: None,
            #[cfg(test)]
            subscription_reader: None,
        })
    }

    #[cfg(test)]
    pub(super) fn with_probe_reader(
        mut self,
        reader: impl Fn(
            &Account,
            &StoredCodexCredentials,
            &str,
            zenith_relay_core::scheduler::refresh::RefreshKind,
        ) -> refresh::Probe
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.probe_reader = Some(Box::new(reader));
        self
    }

    #[cfg(test)]
    pub(super) fn refresh_progress(&self) -> tokio::sync::watch::Receiver<u64> {
        self.refresh.progress()
    }

    fn router(&self) -> Router {
        zenith_relay_core::poison::mutex(&self.live).router.clone()
    }

    pub fn runtime(&self) -> Arc<GatewayRuntime> {
        zenith_relay_core::poison::mutex(&self.live).runtime.clone()
    }

    // A background write increments the inventory epoch even on a different
    // account. Wait out a pending owner decision, but never park the writer
    // behind an account doing network I/O or vice versa.
    async fn lock_observation(
        &self,
        id: Uuid,
    ) -> (
        tokio::sync::MutexGuard<'_, ()>,
        tokio::sync::OwnedMutexGuard<()>,
    ) {
        loop {
            let writer = self.edits.lock().await;
            if let Some(account) = self.auth.host.try_lock_account(id) {
                return (writer, account);
            }
            drop(writer);
            let account = self.auth.host.lock_account(id).await;
            if let Ok(writer) = self.edits.try_lock() {
                return (writer, account);
            }
        }
    }

    fn update_model_access(&self, order: &ModelOrder) {
        zenith_relay_core::poison::mutex(&self.live).update_model_access(order);
    }

    pub(super) fn model_visible(&self, model: &str) -> bool {
        let key = zenith_relay_core::model_id_key(model);
        self.runtime()
            .visible_models_for_secret(&self.key, &zenith_relay_core::WireApi::ALL_NATIVE, now_ms())
            .iter()
            .any(|id| zenith_relay_core::model_id_key(id) == key)
    }

    pub(super) fn observe_usage(workspace: &Arc<Workspace>) {
        workspace.pool.usage.start(workspace);
        economics::Economics::start(workspace);
    }

    pub(super) fn member_statuses(&self) -> MemberStatuses {
        Self::collect_members(self.runtime().candidate_runtime_statuses())
    }

    fn collect_members(rows: Vec<CandidateRuntimeSnapshot>) -> MemberStatuses {
        // Model access limits requests, not the health of accounts in the pool.
        // Siblings of one physical participant may have distinct routes.
        let mut members = MemberStatuses::new();
        for candidate in rows {
            members
                .entry(candidate.member_key.clone())
                .and_modify(|current| {
                    current.available |= candidate.available;
                    current.quota_wait |= candidate.quota_wait;
                    current.linked_quota_wait |= candidate.linked_quota_wait;
                    current.capacity_wait |= candidate.capacity_wait;
                    current.minute_wait |= candidate.minute_wait;
                    current.runtime_wait |= candidate.runtime_wait;
                    current.active_request_count = current
                        .active_request_count
                        .saturating_add(candidate.active_request_count);
                    current.next_retry_at_ms =
                        current.next_retry_at_ms.max(candidate.next_retry_at_ms);
                })
                .or_insert(candidate);
        }
        members
    }

    // The caller holds the inventory lock. Fence the old snapshot before
    // saving, and never publish a candidate for a write that failed.
    pub fn commit(
        &self,
        store: &mut Store,
        next: Vec<Account>,
        changed: &[Uuid],
        refreshed: bool,
    ) -> http::ResponseResult<()> {
        self.commit_inventory(store, next, changed, refreshed, None, None)
    }

    fn commit_observation(
        &self,
        store: &mut Store,
        next: Vec<Account>,
        id: Uuid,
        revision: &TokenDispatchRevision,
    ) -> http::ResponseResult<()> {
        self.commit_inventory(store, next, &[id], true, None, Some(revision))
    }

    pub fn commit_routes(
        &self,
        store: &mut Store,
        next: Vec<Account>,
        changed: &[Uuid],
        routes: Vec<AccountRouteGroup>,
    ) -> http::ResponseResult<()> {
        self.commit_inventory(store, next, changed, false, Some(routes), None)
    }

    fn commit_inventory(
        &self,
        store: &mut Store,
        next: Vec<Account>,
        changed_ids: &[Uuid],
        refreshed: bool,
        routes: Option<Vec<AccountRouteGroup>>,
        observed_revision: Option<&TokenDispatchRevision>,
    ) -> http::ResponseResult<()> {
        // Keep the client error opaque; a fixture can distinguish preparation
        // from a failed durable write without exposing account data.
        let rejected = |stage: &'static str| {
            move |_: &'static str| {
                #[cfg(test)]
                eprintln!("inventory publication failed at {stage}");
                #[cfg(not(test))]
                let _ = stage;
                storage_error()
            }
        };
        let automations = routes
            .as_ref()
            .map(|routes| automations::retarget(store, &next, routes))
            .transpose()?;
        let next_routes = routes.as_deref().unwrap_or(&store.routes);
        let (routing, live_policy) = rotation::inventory(&next, next_routes)
            .prepare(store.pool_routing.as_ref())
            .map_err(rejected("policy"))?;
        let mut live = self.live.lock().map_err(|_| storage_error())?;
        let candidates = accounts_for_runtime(&next, store.auth);
        let rebuild = candidates.len() != live.bindings.len()
            || candidates
                .iter()
                .any(|(account, _)| live.bindings.get(&account.id) != Some(&binding(account)));
        let fences = live.fence_edit(changed_ids);
        let replacement = if rebuild {
            let catalog = LiveCatalog {
                order: &store.model_order,
                reference: &self.model_reference,
                routes: next_routes,
            };
            Some(
                PreparedLive::build(
                    &self.auth,
                    &self.key,
                    candidates,
                    Some((&live, changed_ids)),
                    &self.usage,
                    catalog,
                    self.supply.is_some(),
                )
                .map_err(rejected("runtime"))?,
            )
        } else {
            None
        };
        let previous = {
            // Fence the durable observation, not runtime construction (which
            // also consults the token registry).
            let _revision = match observed_revision {
                Some(revision) => Some(revision.guard().ok_or_else(changed)?),
                None => None,
            };
            store
                .save_inventory(
                    &next,
                    routes.as_deref().unwrap_or(&store.routes),
                    automations.as_ref().unwrap_or(&store.automations),
                    routing.as_ref(),
                )
                .map_err(rejected("save"))?;
            std::mem::replace(&mut store.accounts, next)
        };
        if let Some(routes) = routes {
            store.routes = routes;
        }
        if let Some(automations) = automations {
            store.automations = automations;
        }
        if let Some((draft, staged)) = replacement {
            *live = draft.publish(&self.refresh, &store.model_order);
            staged.commit();
        } else {
            for id in changed_ids {
                live.sync(*id, &store.accounts, &previous, refreshed);
            }
        }
        store.pool_routing = routing;
        resources::publish(&live.runtime, store);
        rotation::publish(&live.runtime, live_policy);
        drop(fences);
        Ok(())
    }
}

fn runtime_rotation(store: &Store) -> Result<PoolRoutingPolicy, &'static str> {
    let inventory = rotation::inventory(&store.accounts, &store.routes);
    inventory.for_runtime(&inventory.reconcile(store.pool_routing.as_ref()))
}

pub(super) fn sync_after_disposition(
    runtime: &GatewayRuntime,
    store: &Store,
    policy: PoolRoutingPolicy,
) {
    resources::publish(runtime, store);
    rotation::publish(runtime, policy);
}

fn binding(account: &Account) -> (Uuid, Uuid) {
    (account.operating.binding, account.operating.revision)
}

fn accounts_for_runtime(
    accounts: &[Account],
    auth: zenith_relay_core::providers::access::AuthSwitches,
) -> Vec<(&Account, StoredCodexCredentials)> {
    projected_candidates(accounts.iter(), auth)
}

fn projected_candidates<'a>(
    accounts: impl Iterator<Item = &'a Account>,
    auth: zenith_relay_core::providers::access::AuthSwitches,
) -> Vec<(&'a Account, StoredCodexCredentials)> {
    accounts
        .filter(|a| {
            auth.account(a.method)
                && a.trash.is_none()
                && a.operating.in_pool
                && a.operating.models.is_some()
        })
        .filter_map(|a| {
            a.stored_credential()
                .filter(|c| a.allows_grant(auth, c, AccountAction::Pool))
                .map(|c| (a, c))
        })
        .collect()
}

pub(super) fn health(account: &Account) -> CandidateHealth {
    let op = &account.operating;
    account_candidate_health(
        op.auth,
        op.health,
        op.subscription.status,
        op.last_error.as_deref(),
    )
}

fn can_dispatch(account: &Account, now: u64) -> bool {
    account.trash.is_none()
        && account.operating.enabled
        && account.operating.in_pool
        && !account.needs_sign_in(now)
        && has_models(account)
}

fn candidate_policy(account: &Account, now: u64) -> RuntimeCandidatePolicy {
    let rules = &account.operating.member_rules;
    RuntimeCandidatePolicy {
        enabled: can_dispatch(account, now),
        draining: rules.draining,
        priority: account
            .operating
            .desktop_settings
            .as_ref()
            .map_or(0, |settings| settings.priority),
        weight: account
            .operating
            .desktop_settings
            .as_ref()
            .map_or(1, |settings| settings.weight),
        allowed_models: account.operating.allowed_models.clone(),
        excluded_models: rules.excluded_models.iter().cloned().collect(),
    }
}

struct LiveCatalog<'a> {
    order: &'a ModelOrder,
    reference: &'a Catalogs,
    routes: &'a [AccountRouteGroup],
}

impl<'previous> PreparedLive<'previous> {
    fn build<'a>(
        auth: &'a Authorization,
        key: &str,
        accounts: Vec<(&Account, StoredCodexCredentials)>,
        previous: Option<(&'previous Live, &[Uuid])>,
        usage: &usage::Observer,
        catalog: LiveCatalog<'_>,
        supply_enabled: bool,
    ) -> Result<(Self, StagedSlots<'a>), &'static str> {
        let now = now_ms();
        let mut bindings = BTreeMap::new();
        let mut staged = StagedSlots {
            authority: &auth.authority,
            inserted: Vec::new(),
        };
        let accounts = accounts
            .into_iter()
            .map(|(account, credential)| {
                let id = credential.local_account_id().to_owned();
                if auth.register(account, &credential)? {
                    staged.inserted.push(id.clone());
                }
                bindings.insert(account.id, binding(account));
                let op = &account.operating;
                Ok(RuntimeChatGptAccount {
                    oauth_client_kind: account.method,
                    id: id.clone(),
                    source_id: id,
                    chatgpt_account_id: credential
                        .provider_account_id()
                        .ok_or("missing account identity")?
                        .into(),
                    chatgpt_user_id: credential.provider_user_id().map(str::to_owned),
                    device_identity:
                        zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
                            AccountRouteScope::resolve(catalog.routes, &account.id.to_string())
                                .device_profile_id(),
                        ),
                    responses_url: CODEX_RESPONSES.into(),
                    basis_points_headers: credential.basis_points_headers().cloned(),
                    models: op.models.clone().unwrap_or_default(),
                    policy: candidate_policy(account, now),
                    health: health(account),
                    quota: CandidateQuota::from_snapshot(&op.quota, now, QUOTA_STALE_AFTER_MS),
                    quota_snapshot: op.quota.clone(),
                    subscription_plan_type: account.plan.clone(),
                    last_used_at_ms: None,
                    proxy: account.proxy()?,
                    proxy_timezone: None,
                })
            })
            .collect::<Result<_, &'static str>>()?;
        let mut keys = vec![RuntimeMixedLocalKey {
            key: LocalGatewayKey {
                id: POOL_KEY.into(),
                secret: key.into(),
            },
            enabled: true,
            source_ids: None,
            account_ids: Some(bindings.values().map(|(id, _)| id.to_string()).collect()),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: None,
        }];
        let mut dispatch_keys = BTreeMap::new();
        let mut image_key = None;
        if supply_enabled {
            let secret = Zeroizing::new(format!(
                "{}{}",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ));
            keys.push(RuntimeMixedLocalKey {
                key: LocalGatewayKey {
                    id: IMAGE_KEY.into(),
                    secret: secret.to_string(),
                },
                enabled: true,
                source_ids: None,
                account_ids: Some(bindings.values().map(|(id, _)| id.to_string()).collect()),
                allowed_models: vec![],
                excluded_models: vec!["*".into()],
                model_prefix: None,
                wire_apis: None,
            });
            image_key = Some(secret);
            for (account, (grant, _)) in &bindings {
                let secret = Zeroizing::new(format!(
                    "{}{}",
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple()
                ));
                keys.push(RuntimeMixedLocalKey {
                    key: LocalGatewayKey {
                        id: format!("hosted-{grant}"),
                        secret: secret.to_string(),
                    },
                    enabled: true,
                    source_ids: None,
                    account_ids: Some(vec![grant.to_string()]),
                    allowed_models: vec![],
                    excluded_models: vec![],
                    model_prefix: None,
                    wire_apis: None,
                });
                dispatch_keys.insert(*account, secret);
            }
        }
        let retained = bindings
            .iter()
            .filter_map(|(id, route)| {
                let (old, edits) = previous?;
                (!edits.contains(id) && old.bindings.get(id) == Some(route))
                    .then(|| route.0.to_string())
            })
            .collect();
        let runtime = GatewayRuntime::prepare_account_revision(
            previous.map(|(old, _)| old.runtime.as_ref()),
            retained,
            accounts,
            keys,
            RuntimeChatGptAuth {
                token_authority: auth.authority.clone(),
                refresh_adapter: auth.refresh.clone(),
                persistence_adapter: auth.persist.clone(),
                refresh_skew_ms: TOKEN_REFRESH_SKEW_MS,
                agent_identities: Default::default(),
            },
            GatewayRuntimeOptions {
                quota_stale_after_ms: QUOTA_STALE_AFTER_MS,
                preserve_oauth_request_ownership: true,
                model_display_order: catalog.order.models.clone(),
                model_metadata_catalog: catalog
                    .reference
                    .metadata
                    .as_ref()
                    .map(|loader| loader.catalog_handle()),
                ..Default::default()
            },
            usage.callback(&bindings),
        )
        .map_err(|_| "cannot build local account pool")?;
        Ok((
            Self {
                runtime,
                bindings,
                dispatch_keys,
                image_key,
            },
            staged,
        ))
    }

    fn publish(self, refresh: &Arc<refresh::Service>, order: &ModelOrder) -> Live {
        let runtime = Arc::new(self.runtime.publish());
        refresh::RuntimeRefresh::new(&self.bindings, refresh).track(&runtime);
        let router = zenith_relay_core::gateway::router(runtime.clone());
        let live = Live {
            runtime,
            router,
            bindings: self.bindings,
            dispatch_keys: self.dispatch_keys,
            image_key: self.image_key,
        };
        live.update_model_access(order);
        live
    }
}

impl Live {
    fn update_model_access(&self, order: &ModelOrder) {
        let allowed = order.enabled_models.clone().unwrap_or_default();
        // Empty shared allow rules normally mean unrestricted.
        let excluded = if allowed.is_empty() {
            BTreeSet::from(["*".into()])
        } else {
            BTreeSet::new()
        };
        let model_rules = ModelRules { allowed, excluded };
        if self.image_key.is_some() {
            let allowed: BTreeSet<_> = order
                .image_prices
                .keys()
                .map(|id| zenith_relay_core::model_id_key(id))
                .filter(|key| model_rules.allows(key))
                .collect();
            let excluded = if allowed.is_empty() {
                BTreeSet::from(["*".into()])
            } else {
                BTreeSet::new()
            };
            self.runtime.update_key_scope(
                IMAGE_KEY,
                CandidateScope {
                    source_ids: None,
                    account_ids: Some(
                        self.bindings
                            .values()
                            .map(|(id, _)| id.to_string())
                            .collect(),
                    ),
                    model_rules: ModelRules { allowed, excluded },
                },
            );
        }
        for id in self.dispatch_keys.keys() {
            let grant = self.bindings[id].0;
            self.runtime.update_key_scope(
                &format!("hosted-{grant}"),
                CandidateScope {
                    source_ids: None,
                    account_ids: Some(BTreeSet::from([grant.to_string()])),
                    model_rules: model_rules.clone(),
                },
            );
        }
        self.runtime.update_key_scope(
            POOL_KEY,
            CandidateScope {
                source_ids: None,
                account_ids: Some(
                    self.bindings
                        .values()
                        .map(|(id, _)| id.to_string())
                        .collect(),
                ),
                model_rules,
            },
        );
    }

    fn sync(&self, id: Uuid, accounts: &[Account], previous: &[Account], refreshed: bool) {
        let Some(route) = self.bindings.get(&id) else {
            return;
        };
        let id_text = route.0.to_string();
        let account = accounts
            .iter()
            .find(|row| row.id == id && binding(row) == *route && row.trash.is_none());
        if let Some(row) = account {
            let now = now_ms();
            if refreshed {
                if let Some(models) = &row.operating.models {
                    self.runtime.update_account_models(&id_text, models);
                }
                self.runtime
                    .update_account_subscription_plan(&id_text, row.plan.as_deref());
                let next_health = health(row);
                let recovery = previous
                    .iter()
                    .find(|old| old.id == id && binding(old) == *route)
                    .and_then(|old| {
                        AccountHealthRecovery::after_refresh(
                            health(old),
                            old.operating.last_error.as_deref(),
                            next_health,
                            row.operating.last_error.as_deref(),
                        )
                    });
                self.runtime.sync_account_refresh_availability_with_quota(
                    &id_text,
                    can_dispatch(row, now),
                    next_health,
                    &row.operating.quota,
                    now,
                    recovery,
                );
            } else {
                self.runtime
                    .update_account_policy(&id_text, candidate_policy(row, now));
            }
        } else {
            self.runtime.remove_candidate(&id_text);
        }
    }
}

pub(super) async fn inference(State(s): State<App>, req: Request) -> Response {
    // The router is mounted only for the localhost workspace, not in either
    // Hosted worker. No customer key, cookie or paid offer grants access here.
    let Some(workspace) = s
        .auth
        .as_ref()
        .and_then(|admin| admin.local_accounts.as_ref())
    else {
        return not_found();
    };
    if req.headers().contains_key(axum::http::header::UPGRADE) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if !workspace.store.lock().is_ok_and(|store| {
        store.pending.as_ref().is_none_or(|edit| {
            store
                .accounts
                .iter()
                .any(|row| row.operating.in_pool && !edit.blocks(row.id))
        })
    }) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    workspace
        .pool
        .router()
        .oneshot(req)
        .await
        .unwrap_or_else(|never| match never {})
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum AccountChange {
    Enabled {
        revision: Uuid,
        enabled: bool,
        operation_id: Option<Uuid>,
        rules_revision: Option<Uuid>,
    },
    Proxy {
        revision: Uuid,
        url: Option<Secret>,
    },
    StoredProxy {
        revision: Uuid,
        proxy_id: Uuid,
    },
    AutomaticProxy {
        revision: Uuid,
    },
    Refresh {
        revision: Uuid,
    },
    MemberRules(member_rules::Update),
    QuotaLimit(quota_limits::Update),
}

enum ProxyChoice {
    DirectOrCustom(Option<Secret>),
    Stored(Uuid),
    Automatic,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MembershipChange {
    accounts: Vec<Target>,
    in_pool: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Clone, Copy)]
struct Target {
    id: Uuid,
    revision: Uuid,
}

impl From<&Account> for Target {
    fn from(account: &Account) -> Self {
        Self {
            id: account.id,
            revision: account.operating.revision,
        }
    }
}

pub(super) fn changed() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_changed",
        "Refresh the account and try again.",
    )
}

fn not_ready() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_not_ready",
        "Check sign-in and plan access.",
    )
}

fn refresh_failed() -> Response {
    http::error(
        StatusCode::BAD_GATEWAY,
        "local_account_refresh_failed",
        "Cannot refresh this account from the provider.",
    )
}

fn connected_grant(account: &Account, now: u64) -> Option<StoredCodexCredentials> {
    if account.state(now) != "connected" {
        return None;
    }
    account
        .stored_credential()
        .filter(StoredCodexCredentials::has_oauth)
}

pub(super) fn linked_quota_reader(account: &Account, now: u64) -> Option<Option<u64>> {
    if !shares_quota(account.method) {
        return None;
    }
    native_quota_reader(account, now)
}

fn native_quota_reader(account: &Account, now: u64) -> Option<Option<u64>> {
    if account.trash.is_some()
        || !supports_native_quota(account.method)
        || !account.operating.enabled
        || account.operating.member_rules.draining
    {
        return None;
    }
    let credential = connected_grant(account, now)?;
    Some(
        credential
            .expires_at_ms()
            .filter(|_| credential.refresh_token().is_none()),
    )
}

pub(super) fn can_display_linked_quota(account: &Account) -> bool {
    health(account).is_eligible()
        && account
            .operating
            .quota
            .error
            .as_ref()
            .is_none_or(|error| error.code != error_codes::QUOTA_UNAUTHORIZED)
}

fn pool_grant(account: &Account, grant: &StoredCodexCredentials) -> bool {
    let mut buffer = Uuid::encode_buffer();
    let binding = account
        .operating
        .binding
        .hyphenated()
        .encode_lower(&mut buffer);
    eligible_pool_grant(account.method, binding, grant)
}

pub(super) fn can_admit(account: &Account, now: u64) -> bool {
    account.state(now) == "connected"
        && account
            .stored_credential()
            .is_some_and(|c| pool_grant(account, &c))
}

fn account_catalog(account: &Account) -> Option<AccountPoolCatalog<'_>> {
    Some(AccountPoolCatalog::new(
        account.operating.models.as_deref()?,
        account.method,
        account.plan.as_deref(),
        !GatewayRuntimeOptions::default().native_codex_images_only,
    ))
}

pub(super) fn has_models(account: &Account) -> bool {
    account_catalog(account).is_some_and(|catalog| catalog.model_ids().next().is_some())
}

pub(super) async fn change(
    State(s): State<App>,
    approval: Option<axum::Extension<super::super::desktop_auth::Binding>>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(input): http::JsonInput<AccountChange>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    match input {
        AccountChange::Refresh { revision } => {
            refresh::card(&workspace, Target { id, revision }).await?;
        }
        AccountChange::MemberRules(mut update) => {
            update.normalize()?;
            let identity = {
                let store = workspace.store.lock().map_err(|_| storage_error())?;
                operations::Identity::new(&store, update.operation_id, ("rules", id, &update))?
            };
            return operations::execute(&s, &workspace, &tag, identity, move |store| {
                let next = member_rules::prepare(store, id, update)?;
                Ok(Change::new(store, next, vec![id], None))
            })
            .await;
        }
        AccountChange::QuotaLimit(update) => quota_limits::apply(&workspace, id, update)?,
        AccountChange::Enabled {
            revision,
            enabled,
            operation_id,
            rules_revision,
        } => {
            if operation_id.is_some() && rules_revision.is_none() {
                return Err(invalid().into());
            }
            let identity = {
                let store = workspace.store.lock().map_err(|_| storage_error())?;
                operations::Identity::new(
                    &store,
                    operation_id,
                    ("enabled", id, revision, rules_revision, enabled),
                )?
            };
            return operations::execute(&s, &workspace, &tag, identity, move |store| {
                let target = Target { id, revision };
                let current = selected_account(store, &target)?;
                if rules_revision
                    .is_some_and(|expected| current.operating.member_rules.revision != expected)
                {
                    return Err(changed().into());
                }
                let mut next = store.accounts.clone();
                let row = find(&mut next, &target)?;
                if row.operating.enabled != enabled {
                    row.operating.enabled = enabled;
                    row.operating.member_rules.revision = Uuid::new_v4();
                }
                Ok(Change::new(store, next, vec![id], None))
            })
            .await;
        }
        AccountChange::Proxy { revision, url } => {
            if !super::local_origin(&s.origin) && url.is_some() {
                return Err(proxy_unavailable().into());
            }
            let _lease = if url.is_some() {
                let axum::Extension(binding) =
                    approval.ok_or_else(super::super::desktop_auth::required)?;
                Some(binding.lock(&s, &tag).await?)
            } else {
                None
            };
            change_proxy(
                &workspace,
                Target { id, revision },
                ProxyChoice::DirectOrCustom(url),
            )
            .await?;
        }
        AccountChange::StoredProxy { revision, proxy_id } => {
            change_proxy(
                &workspace,
                Target { id, revision },
                ProxyChoice::Stored(proxy_id),
            )
            .await?;
        }
        AccountChange::AutomaticProxy { revision } => {
            change_proxy(&workspace, Target { id, revision }, ProxyChoice::Automatic).await?;
        }
    }
    supply::renew(&workspace).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn selected_account<'a>(store: &'a Store, target: &Target) -> http::ResponseResult<&'a Account> {
    if !store.is_selected(target.id) {
        return Err(changed().into());
    }
    account_for_target(&store.accounts, target)
}

fn proxy_unavailable() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_proxy_unavailable",
        "The saved proxy is not available.",
    )
}

async fn change_proxy(
    workspace: &Arc<Workspace>,
    target: Target,
    choice: ProxyChoice,
) -> http::ResponseResult<()> {
    if workspace
        .pool
        .supply
        .as_ref()
        .is_some_and(supply::Bridge::is_server)
    {
        return Err(proxy_unavailable().into());
    }
    let _write = workspace.pool.proxy_writes.try_lock().map_err(|_| busy())?;
    let assignments = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        let row = selected_account(&store, &target)?;
        if matches!(choice, ProxyChoice::Automatic) && row.operating.proxy.is_some() {
            return Ok(());
        }
        let mut count = HashMap::new();
        if matches!(choice, ProxyChoice::Automatic) {
            for id in store
                .accounts
                .iter()
                .filter(|row| row.trash.is_none())
                .filter_map(|row| row.operating.proxy_id)
            {
                *count.entry(id).or_insert(0) += 1;
            }
        }
        count
    };
    let (proxy_id, url) = match choice {
        ProxyChoice::DirectOrCustom(url) => {
            let url = url
                .as_ref()
                .map(|raw| zenith_relay_core::proxy::normalize_proxy_url(&raw.0))
                .transpose()
                .map_err(|_| invalid())?
                .map(Secret);
            (None, url)
        }
        choice => {
            let selected = if let ProxyChoice::Stored(id) = choice {
                Some(id)
            } else {
                None
            };
            let vault = workspace
                .proxy_vault
                .as_ref()
                .ok_or_else(proxy_unavailable)?;
            let (id, raw) = vault
                .proxy_for_local_account(selected, &assignments)
                .await
                .map_err(|err| match err {
                    crate::vault::Error::Invalid | crate::vault::Error::Stale => {
                        proxy_unavailable()
                    }
                    _ => storage_error(),
                })?;
            let url = std::str::from_utf8(&raw).map_err(|_| storage_error())?;
            let normalized =
                zenith_relay_core::proxy::normalize_proxy_url(url).map_err(|_| storage_error())?;
            (Some(id), Some(Secret(normalized)))
        }
    };
    // The vault supplies a snapshot, never a fallback. Recheck the account
    // after awaiting it and fence any request using the previous route.
    let _guard = workspace
        .pool
        .auth
        .host
        .try_lock_account(target.id)
        .ok_or_else(busy)?;
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    selected_account(&store, &target)?;
    let mut next = store.accounts.clone();
    let row = find(&mut next, &target)?;
    let route_changed = url.as_ref().map(|secret| &secret.0)
        != row.operating.proxy.as_ref().map(|secret| &secret.0);
    if !route_changed && row.operating.proxy_id == proxy_id {
        return Ok(());
    }
    row.operating.proxy = url;
    row.operating.proxy_id = proxy_id;
    if route_changed {
        row.operating.invalidate_observations();
    }
    workspace
        .pool
        .commit(&mut store, next, &[target.id], false)?;
    if route_changed {
        reconcile_refresh(workspace, &store);
    }
    Ok(())
}

#[cfg(test)]
fn apply_membership(
    workspace: &Arc<Workspace>,
    input: MembershipChange,
) -> http::ResponseResult<()> {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let change = prepare_membership(&store, input)?;
    workspace
        .pool
        .commit(&mut store, change.accounts, &change.ids, false)?;
    reconcile_refresh(workspace, &store);
    Ok(())
}

fn prepare_membership(store: &Store, input: MembershipChange) -> http::ResponseResult<Change> {
    let ids: BTreeSet<_> = input.accounts.iter().map(|target| target.id).collect();
    if ids.len() != input.accounts.len() || !(1..=MAX_BATCH).contains(&ids.len()) {
        return Err(invalid().into());
    }
    let mut next = store.accounts.clone();
    for target in &input.accounts {
        if !store.is_selected(target.id) {
            return Err(changed().into());
        }
        let row = find(&mut next, target)?;
        if input.in_pool && (!store.auth.account(row.method) || !can_admit(row, now_ms())) {
            return Err(not_ready().into());
        }
        if row.operating.in_pool != input.in_pool {
            row.operating.in_pool = input.in_pool;
            row.operating.member_rules.revision = Uuid::new_v4();
        }
    }
    Ok(Change::new(store, next, ids.into_iter().collect(), None))
}

fn find<'a>(accounts: &'a mut [Account], target: &Target) -> http::ResponseResult<&'a mut Account> {
    let index = target_index(accounts, target)?;
    Ok(&mut accounts[index])
}

fn account_for_target<'a>(
    accounts: &'a [Account],
    target: &Target,
) -> http::ResponseResult<&'a Account> {
    Ok(&accounts[target_index(accounts, target)?])
}

fn target_index(accounts: &[Account], target: &Target) -> http::ResponseResult<usize> {
    let index = accounts
        .iter()
        .position(|a| a.id == target.id && a.trash.is_none())
        .ok_or_else(not_found)?;
    if accounts[index].operating.revision != target.revision {
        return Err(changed().into());
    }
    Ok(index)
}

#[cfg(test)]
mod tests;
