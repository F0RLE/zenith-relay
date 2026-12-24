//! Primary-host credential workspace. Private localhost tools are not server routes.
mod account_routes;
mod authority;
mod automations;
mod handoff;
mod pool;
mod sign_in;
mod store;
pub use store::recovery::{AccountCheckpoint, AccountPoint, AccountReplica, account_checkpoint};
#[cfg(feature = "local-account-workspace")]
mod transfer;
#[cfg(feature = "local-account-workspace")]
pub(super) const IMPORT_LIMIT: usize = transfer::MAX_UPLOAD;
#[cfg(not(feature = "local-account-workspace"))]
pub(super) const IMPORT_LIMIT: usize = 0;

use super::{Admin, App, OwnerCookie, denied, http, owner_mutation_context, projection};
use crate::{config::Config, vault::Vault};
use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zenith_relay_core::{
    CandidateRuntimeSnapshot,
    accounts::{
        AccountEmailCode, AccountRouteGroup, fetch_email_code_for_email,
        linked_quota::uses_linked_quota, mask_account_email,
    },
    providers::connectors::{AccountConnector, AccountMethod},
    quota::QuotaSnapshot,
};

#[derive(Default)]
struct Work {
    #[cfg(test)]
    fixture_exchange: bool,
    #[cfg(feature = "local-account-workspace")]
    reviews: Vec<transfer::Review>,
    attempts: Vec<Arc<sign_in::Attempt>>,
    latest_sign_in: HashMap<Option<Uuid>, (Uuid, hmac::Tag, u64)>,
}

pub(crate) struct Workspace {
    store: authority::SharedStore,
    pool: pool::Pool,
    work: Mutex<Work>,
    proxy_vault: Option<Vault>,
}

impl Workspace {
    #[cfg(test)]
    pub(super) fn authorization_fixture(root: &std::path::Path) -> Arc<Self> {
        sign_in::tests::authorization_workspace(root)
    }

    pub(super) fn expense_accounts(&self) -> http::ResponseResult<Vec<super::economics::Account>> {
        let store = self.store.lock().map_err(|_| storage_error())?;
        let cards = AccountCards::new(&store.accounts, &store.routes);
        Ok(cards
            .iter()
            .filter(|(_, account, _)| account.trash.is_none())
            .map(|(card, account, _)| super::economics::Account {
                id: card.id,
                label: display_label(&card.label).into_owned(),
                cost: account.operating.member_rules.purchase_cost_micro_usd,
            })
            .collect())
    }

    pub(super) fn local_model_visible(&self, model: &str) -> bool {
        self.pool.model_visible(model)
    }

    pub(super) fn catalog_snapshot(&self) -> http::ResponseResult<serde_json::Value> {
        pool::catalog::snapshot(self)
    }
}

impl Admin {
    pub async fn enable_server_accounts(
        &mut self,
        config: &Config,
        web: Option<&Path>,
        dir: &Path,
        runtime: &sqlx::PgPool,
    ) -> Result<(), &'static str> {
        let port = config
            .server
            .account_supply_port
            .ok_or("server account supply is disabled")?;
        let origin = &config.server.public_origin;
        let web = web.ok_or("server accounts require the Hosted website")?;
        let endpoint = crate::account_link::endpoint(port);
        let (listener, signer) =
            crate::account_link::Listener::bind(origin, port, web, dir).await?;
        let mut store = store::Store::open(origin, dir, web)?;
        store.auth = config.network.auth;
        store.bind_server(runtime, origin, &endpoint).await?;
        let bridge =
            pool::supply::Bridge::server(runtime.clone(), origin.clone(), endpoint, signer);
        self.open_accounts(store, None, Some(bridge), runtime, origin)
            .await?;
        let workspace = self
            .local_accounts
            .as_ref()
            .ok_or("missing server workspace")?;
        pool::supply::start(workspace, listener);
        Ok(())
    }

    #[cfg(feature = "local-account-workspace")]
    pub async fn enable_local_accounts(
        &mut self,
        config: &Config,
        web: Option<&Path>,
        dir: &Path,
        proxy_vault: Option<Vault>,
        runtime: &sqlx::PgPool,
    ) -> Result<(), &'static str> {
        check_local_account_origin(config)?;
        let web = web.ok_or("local accounts require the Hosted website")?;
        let mut store = store::Store::open(&config.server.public_origin, dir, web)?;
        store.auth = config.network.auth;
        self.open_accounts(
            store,
            proxy_vault,
            None,
            runtime,
            &config.server.public_origin,
        )
        .await
    }

    #[cfg(feature = "local-account-workspace")]
    pub async fn enable_local_account_supply(
        &mut self,
        config: &Config,
        web: Option<&Path>,
        dir: &Path,
        vault: Vault,
        runtime: &sqlx::PgPool,
        port: u16,
    ) -> Result<(), &'static str> {
        check_local_account_origin(config)?;
        let origin = &config.server.public_origin;
        if port < 1024 {
            return Err("a dedicated local account supply port is required");
        }
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|_| "cannot bind local account supply")?;
        let address = listener
            .local_addr()
            .map_err(|_| "cannot read local account supply address")?;
        let bridge = pool::supply::Bridge::new(runtime.clone(), origin.clone(), address);
        let web = web.ok_or("local accounts require the Hosted website")?;
        let mut store = store::Store::open(origin, dir, web)?;
        store.auth = config.network.auth;
        self.open_accounts(store, Some(vault), Some(bridge), runtime, origin)
            .await?;
        let workspace = self
            .local_accounts
            .as_ref()
            .ok_or("missing local workspace")?;
        pool::supply::start(workspace, listener);
        Ok(())
    }

    async fn open_accounts(
        &mut self,
        store: store::Store,
        proxy_vault: Option<Vault>,
        supply: Option<pool::supply::Bridge>,
        runtime: &sqlx::PgPool,
        origin: &str,
    ) -> Result<(), &'static str> {
        let store = Arc::new(Mutex::new(store));
        let pool = pool::Pool::with_supply(store.clone(), supply)?;
        let reference = pool.model_reference.clone();
        let workspace = Arc::new(Workspace {
            store,
            pool,
            work: Mutex::default(),
            proxy_vault,
        });
        pool::operations::recover(&workspace, runtime, origin)
            .await
            .map_err(|_| "cannot reconcile the private account inventory")?;
        pool::Pool::observe_usage(&workspace);
        pool::start_automations(&workspace);
        {
            let store = workspace
                .store
                .lock()
                .map_err(|_| "cannot read local accounts")?;
            pool::reconcile_refresh(&workspace, &store);
        }
        reference.start();
        self.model_reference = Some(reference);
        self.local_accounts = Some(workspace);
        Ok(())
    }
}

#[cfg(feature = "local-account-workspace")]
pub fn check_local_account_origin(config: &Config) -> Result<(), &'static str> {
    if !config.server.bind.ip().is_loopback() || !local_origin(&config.server.public_origin) {
        return Err("local accounts require a loopback listener and a localhost HTTPS origin");
    }
    Ok(())
}

pub(crate) fn local_origin(origin: &str) -> bool {
    url::Url::parse(origin).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("localhost")
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

pub(crate) fn routes(origin: &str) -> Router<App> {
    let admin = Router::new()
        .merge(automations::routes())
        .route("/api/hosted/v1/admin/local-accounts", get(read))
        .route(
            "/api/hosted/v1/admin/local-accounts/identities",
            post(reveal_identities),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/membership",
            post(pool::operations::membership),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/operations/{id}",
            get(pool::operations::status),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/model-access",
            post(pool::catalog::access),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/sale-pricing",
            get(pool::sale_pricing::read).put(pool::sale_pricing::save),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/sale-pricing/estimate",
            post(pool::sale_pricing::estimate),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/supply",
            post(pool::supply::activate),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/{id}/settings",
            post(pool::change),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/{id}/member",
            get(pool::read_member_rules),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/{id}/route",
            post(account_routes::select),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/sign-in",
            post(sign_in::start),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/sign-in/{id}",
            get(sign_in::status).delete(sign_in::cancel),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/sign-in/{id}/callback",
            post(sign_in::receive_callback),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/email-code",
            post(fetch_email_code),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/{id}/notes",
            post(reveal_notes).patch(update_notes),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/{id}/disposition",
            post(change_disposition),
        )
        .layer(DefaultBodyLimit::max(64 * 1024))
        .merge(pool::rotation::routes());
    if !cfg!(feature = "local-account-workspace") || !local_origin(origin) {
        return admin;
    }
    #[cfg(feature = "local-account-workspace")]
    let admin = admin
        .route(
            "/api/hosted/v1/auth/customer/local",
            post(open_local_customer),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/import",
            post(transfer::review).layer(DefaultBodyLimit::max(transfer::MAX_UPLOAD)),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/import/{id}",
            post(transfer::apply)
                .delete(transfer::cancel)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/hosted/v1/admin/local-accounts/export",
            post(transfer::export).layer(DefaultBodyLimit::max(64 * 1024)),
        );
    admin.merge(handoff::routes()).nest(
        "/api/hosted/v1/local-pool",
        Router::new().fallback(pool::inference),
    )
}

#[cfg(feature = "local-account-workspace")]
async fn open_local_customer(State(s): State<App>, headers: HeaderMap) -> Response {
    let Some(customer) = s.customer.as_ref().filter(|c| c.local_cabinet()) else {
        return not_found();
    };
    match owner_mutation_context(&s, &headers) {
        Ok((_, tag)) => customer.open_local(&s, &tag, &headers).await,
        Err(error) => error.response(),
    }
}

async fn authorize(
    s: &App,
    headers: &HeaderMap,
    write: bool,
) -> http::ResponseResult<(Arc<Workspace>, hmac::Tag)> {
    let (admin, tag) = if write {
        owner_mutation_context(s, headers).map_err(|error| error.response())?
    } else {
        let cookie = OwnerCookie::read(s, headers).map_err(|_| denied())?;
        (cookie.admin, cookie.session_tag())
    };
    let workspace = admin.local_accounts.as_ref().ok_or_else(not_found)?;
    projection::required(projection::read_mode(s, &tag).await)?;
    Ok((workspace.clone(), tag))
}

#[derive(Serialize)]
struct AccountView<'a> {
    id: Uuid,
    card_id: Uuid,
    revision: Uuid,
    rules_revision: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    trash_revision: Option<Uuid>,
    connector_id: &'static str,
    method: AccountMethod,
    methods: Vec<AccountMethod>,
    label: Cow<'a, str>,
    identity_available: bool,
    note: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    imported_proxy_endpoint: Option<&'a str>,
    proxy_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy_id: Option<Uuid>,
    plan: Option<&'a str>,
    state: &'static str,
    expires_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    token_renewing: bool,
    exportable: bool,
    enabled: bool,
    draining: bool,
    in_pool: bool,
    pool_eligible: bool,
    models_ready: bool,
    health: zenith_relay_core::accounts::AccountHealthState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pool_status: Option<PoolMemberStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    siwc_retry_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pool_rank: Option<usize>,
    economics: pool::AccountEconomicsView,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error_code: Option<String>,
    quota: &'a QuotaSnapshot,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    quota_sign_in_methods: Vec<AccountMethod>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    linked_quota_readers: Vec<QuotaReaderView<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    linked_subscriptions: Vec<LinkedSubscriptionView<'a>>,
    #[serde(flatten)]
    quota_limits: pool::QuotaLimitControls,
    subscription_until_ms: Option<u64>,
}

#[derive(Serialize)]
struct QuotaReaderView<'a> {
    method: AccountMethod,
    access_only_expires_at_ms: Option<u64>,
    subscription_until_ms: Option<u64>,
    display_eligible: bool,
    quota: &'a QuotaSnapshot,
}

#[derive(Serialize)]
struct LinkedSubscriptionView<'a> {
    method: AccountMethod,
    plan: &'a str,
    active_until_ms: Option<u64>,
    observed_at_ms: Option<u64>,
    access_only_expires_at_ms: Option<u64>,
}

#[derive(Serialize)]
struct TrashedAccountView<'a> {
    id: Uuid,
    label: Cow<'a, str>,
    trash_id: Uuid,
    trashed_at_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum PoolMemberStatus {
    Rotation,
    Waiting,
    Error,
    Disabled,
}

fn pool_status(
    account: &store::Account,
    state: &str,
    runtime: Option<&CandidateRuntimeSnapshot>,
    now: u64,
) -> PoolMemberStatus {
    let operating = &account.operating;
    if !operating.enabled || operating.member_rules.draining {
        PoolMemberStatus::Disabled
    } else if state != "connected" || !pool::health(account).is_eligible() {
        PoolMemberStatus::Error
    } else if runtime.is_some_and(|candidate| candidate.available) {
        PoolMemberStatus::Rotation
    } else if runtime.is_some_and(|candidate| {
        candidate.quota_wait
            || candidate.capacity_wait
            || candidate.next_retry_at_ms.is_some_and(|at| at > now)
    }) {
        PoolMemberStatus::Waiting
    } else {
        PoolMemberStatus::Error
    }
}

async fn read(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, false).await?;
    workspace.with_member_view(
        zenith_relay_core::GatewayRuntime::candidate_runtime_order,
        |store, runtime| {
            let now = now_ms();
            let economics = workspace.pool.economics.snapshot(store, now);
            let mut view = inventory_view(store, now, runtime, &economics, |id| {
                workspace.pool.auth.authority.renewing_generation(id)
            });
            view["saved_proxy_routes"] = workspace.proxy_vault.is_some().into();
            let server = !local_origin(&s.origin);
            sign_in::advertise(&mut view, server, store.auth);
            if server && let Some(items) = view["items"].as_array_mut() {
                for item in items {
                    item["exportable"] = false.into();
                }
            }
            Ok(http::success(view))
        },
    )
}

fn display_label(label: &str) -> Cow<'_, str> {
    if label.contains('@') {
        Cow::Owned(mask_account_email(label))
    } else {
        Cow::Borrowed(label)
    }
}

struct AccountCards<'a> {
    accounts: &'a [store::Account],
    by_id: HashMap<String, &'a store::Account>,
    groups: HashMap<&'a str, &'a AccountRouteGroup>,
}

impl<'a> AccountCards<'a> {
    fn new(accounts: &'a [store::Account], routes: &'a [AccountRouteGroup]) -> Self {
        Self {
            accounts,
            by_id: accounts
                .iter()
                .map(|row| (row.id.to_string(), row))
                .collect(),
            groups: routes
                .iter()
                .flat_map(|group| group.account_ids.iter().map(move |id| (id.as_str(), group)))
                .collect(),
        }
    }

    fn iter(
        &self,
    ) -> impl Iterator<
        Item = (
            &'a store::Account,
            &'a store::Account,
            Option<&'a AccountRouteGroup>,
        ),
    > + '_ {
        self.accounts.iter().filter_map(|card| {
            let card_id = card.id.to_string();
            let group = self.groups.get(card_id.as_str()).copied();
            if group.is_some_and(|group| group.account_ids[0] != card_id) {
                return None;
            }
            let route = group.map_or(card, |group| self.by_id[&group.selected_account_id]);
            Some((card, route, group))
        })
    }
}

#[cfg(test)]
fn inventory(store: &store::Store, now: u64) -> serde_json::Value {
    inventory_view(
        store,
        now,
        &HashMap::new(),
        &pool::EconomicsSnapshot::default(),
        |_| None,
    )
}

fn inventory_view(
    store: &store::Store,
    now: u64,
    runtime: &HashMap<String, CandidateRuntimeSnapshot>,
    economics: &pool::EconomicsSnapshot,
    renewing_generation: impl Fn(&str) -> Option<u64>,
) -> serde_json::Value {
    let cards = AccountCards::new(&store.accounts, &store.routes);
    let accounts = &cards.by_id;
    let quota_catalog = sign_in::quota_catalog(store.auth);
    let mut items = Vec::new();
    let mut trashed = Vec::new();
    for (card, account, group) in cards.iter() {
        if let Some(trash) = account.trash {
            trashed.push(TrashedAccountView {
                id: account.id,
                label: display_label(&card.label),
                trash_id: trash.id,
                trashed_at_ms: trash.at_ms,
            });
            continue;
        }
        let operating = &account.operating;
        let plan = account.observed_plan();
        let state = account.state(now);
        let group_readers = || {
            group
                .iter()
                .flat_map(|group| &group.account_ids)
                .map(|id| accounts[id])
        };
        let mut linked_quota_readers = Vec::new();
        let mut linked_subscriptions = Vec::new();
        let needs_quota_readers = uses_linked_quota(account.method);
        let quota_sign_in_methods = if needs_quota_readers && state == "connected" {
            sign_in::quota_methods(&quota_catalog, account, group_readers(), now)
        } else {
            Vec::new()
        };
        let needs_subscription = operating.subscription.active_until_ms.is_none() || plan.is_none();
        if state != "sign_in_required" && (needs_quota_readers || needs_subscription) {
            for reader in group_readers().filter(|reader| reader.id != account.id) {
                let Some(access_only_expires_at_ms) = pool::linked_quota_reader(reader, now) else {
                    continue;
                };
                let subscription = &reader.operating.subscription;
                let display_eligible = pool::can_display_linked_quota(reader);
                if needs_quota_readers {
                    linked_quota_readers.push(QuotaReaderView {
                        method: reader.method.into(),
                        access_only_expires_at_ms,
                        subscription_until_ms: subscription.active_until_ms,
                        display_eligible,
                        quota: &reader.operating.quota,
                    });
                }
                if needs_subscription
                    && display_eligible
                    && let Some(plan) = reader.observed_plan()
                {
                    linked_subscriptions.push(LinkedSubscriptionView {
                        method: reader.method.into(),
                        plan,
                        active_until_ms: subscription.active_until_ms,
                        observed_at_ms: subscription.updated_at_ms,
                        access_only_expires_at_ms,
                    });
                }
            }
        }
        let routes = std::iter::once(account)
            .chain(group_readers().filter(|row| row.id != account.id))
            .map(|row| (row.id, row.method.into()));
        let member = operating
            .in_pool
            .then(|| {
                let key = zenith_relay_core::scheduler::account_member_key(
                    &operating.binding.to_string(),
                );
                runtime.get(&key)
            })
            .flatten();
        items.push(AccountView {
            id: account.id,
            card_id: card.id,
            revision: operating.revision,
            rules_revision: operating.member_rules.revision,
            trash_revision: group.map(|_| account.trash_revision(group_readers())),
            connector_id: account.method.connector_id(),
            method: account.method.into(),
            methods: group.map_or_else(
                || vec![account.method.into()],
                |group| {
                    group
                        .account_ids
                        .iter()
                        .map(|id| accounts[id].method.into())
                        .collect()
                },
            ),
            label: display_label(&card.label),
            identity_available: account.has_saved_identity(),
            note: &card.note,
            imported_proxy_endpoint: account.imported_proxy_endpoint.as_deref(),
            proxy_endpoint: account.proxy_endpoint(),
            proxy_id: operating.proxy_id,
            plan,
            state,
            expires_at_ms: account.expires_at_ms(),
            token_renewing: state == "connected"
                && renewing_generation(&operating.binding.to_string()).is_some_and(|generation| {
                    account
                        .stored_credential()
                        .is_some_and(|grant| grant.generation() == generation)
                }),
            exportable: account.can_export(now),
            enabled: operating.enabled,
            draining: operating.member_rules.draining,
            in_pool: operating.in_pool,
            pool_eligible: pool::can_admit(account, now),
            models_ready: pool::has_models(account),
            health: operating.health,
            pool_status: operating
                .in_pool
                .then(|| pool_status(account, state, member, now)),
            siwc_retry_at_ms: member
                .filter(|row| {
                    needs_quota_readers
                        && !row.available
                        && row.quota_wait
                        && !row.linked_quota_wait
                        && !row.balance_wait
                })
                .and_then(|row| row.next_retry_at_ms)
                .filter(|at| *at > now),
            pool_rank: member.map(|row| row.display_rank),
            economics: economics.account(
                account.id,
                routes,
                operating.member_rules.purchase_cost_micro_usd,
            ),
            last_error_code: operating
                .last_error
                .as_deref()
                .and_then(zenith_relay_core::normalize_error_code),
            quota: &operating.quota,
            quota_sign_in_methods,
            linked_quota_readers,
            linked_subscriptions,
            quota_limits: pool::quota_limit_controls(account, group_readers(), now),
            subscription_until_ms: operating.subscription.active_until_ms,
        });
    }
    serde_json::json!({
        "items": items,
        "trashed": trashed,
        "member_rules": true,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentitySelection {
    ids: Vec<Uuid>,
}

#[derive(Serialize)]
struct AccountIdentityView {
    id: Uuid,
    revision: Uuid,
    identity: String,
}

async fn reveal_identities(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<IdentitySelection>,
) -> http::ResponseResult {
    let (workspace, _) = authorize(&s, &headers, true).await?;
    if input.ids.is_empty() || input.ids.len() > store::MAX_ACCOUNTS {
        return Err(invalid().into());
    }
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    Ok(http::success(serde_json::json!({
        "items": selected_identities(&store, &input.ids.into_iter().collect()),
    })))
}

fn selected_identities(
    store: &store::Store,
    requested: &HashSet<Uuid>,
) -> Vec<AccountIdentityView> {
    store
        .accounts
        .iter()
        .filter(|row| {
            requested.contains(&row.id)
                && row.trash.is_none()
                && row.has_saved_identity()
                && store.is_selected(row.id)
        })
        .filter_map(|row| {
            let credential = row.stored_credential()?;
            Some(AccountIdentityView {
                id: row.id,
                revision: row.operating.revision,
                identity: credential.reveal_identity()?.to_owned(),
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct DispositionRequest {
    operation_id: Option<Uuid>,
    #[serde(flatten)]
    action: store::Disposition,
}

async fn change_disposition(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(input): http::JsonInput<DispositionRequest>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let identity = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        pool::operations::Identity::new(
            &store,
            input.operation_id,
            ("disposition", id, input.action),
        )?
    };
    pool::operations::execute(&s, &workspace, &tag, identity, move |store| {
        pool::operations::Change::disposition(store, id, input.action)
    })
    .await
}

fn disposition_error(error: store::DispositionError) -> Response {
    match error {
        store::DispositionError::Missing => not_found(),
        store::DispositionError::Storage => storage_error(),
        store::DispositionError::Changed => pool::changed(),
    }
}

fn dispose(
    workspace: &Workspace,
    store: &mut store::Store,
    id: Uuid,
    action: store::Disposition,
    now: u64,
) -> http::ResponseResult<()> {
    let members: Vec<_> = store.route_ids(id).collect();
    let bindings: Vec<_> = store
        .accounts
        .iter()
        .filter(|row| members.contains(&row.id))
        .map(|row| row.operating.binding.to_string())
        .collect();
    let runtime = workspace.pool.runtime();
    let policy = store
        .change_disposition(id, action, now)
        .map_err(disposition_error)?;
    if matches!(
        action,
        store::Disposition::Trash { .. } | store::Disposition::Purge { .. }
    ) {
        for binding in bindings {
            runtime.update_account_policy(
                &binding,
                zenith_relay_core::RuntimeCandidatePolicy {
                    enabled: false,
                    ..Default::default()
                },
            );
            workspace.pool.auth.authority.remove(&binding);
        }
        pool::sync_after_disposition(&runtime, store, policy);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailCodeRequest {
    email: String,
}

async fn fetch_email_code(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<EmailCodeRequest>,
) -> http::ResponseResult {
    let _ = authorize(&s, &headers, true).await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| {
            http::error(
                StatusCode::BAD_GATEWAY,
                "email_code_unavailable",
                "Email code is unavailable.",
            )
        })?;
    let result = fetch_email_code_for_email(&client, &input.email)
        .await
        .map_err(|_| {
            http::error(
                StatusCode::BAD_GATEWAY,
                "email_code_unavailable",
                "Email code is unavailable.",
            )
        })?;
    Ok(http::success(AccountEmailCode {
        code: result.code,
        link: result.link,
    }))
}

async fn reveal_notes(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<super::desktop_auth::Binding>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let _lease = binding.lock(&s, &tag).await?;
    let store = workspace.store.lock().map_err(|_| storage_error())?;
    let account = store
        .active_account(store.notes_id(id))
        .ok_or_else(not_found)?;
    Ok(http::success(&account.login_notes))
}

async fn update_notes(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<super::desktop_auth::Binding>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(patch): http::JsonInput<store::LoginNotesPatch>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    let _lease = binding.lock(&s, &tag).await?;
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let id = store.notes_id(id);
    let mut accounts = store.accounts.clone();
    let account = accounts
        .iter_mut()
        .find(|row| row.id == id && row.trash.is_none())
        .ok_or_else(not_found)?;
    account.login_notes.apply(&patch).map_err(|_| invalid())?;
    store.save(&accounts).map_err(|_| storage_error())?;
    store.accounts = accounts;
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn matches_session(a: &hmac::Tag, b: &hmac::Tag) -> bool {
    bool::from(a.as_ref().ct_eq(b.as_ref()))
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "local_account_invalid",
        "Invalid local account request.",
    )
}

fn not_found() -> Response {
    http::error(
        StatusCode::NOT_FOUND,
        "local_account_missing",
        "Local account operation not found.",
    )
}

fn storage_error() -> Response {
    http::error(
        StatusCode::SERVICE_UNAVAILABLE,
        "local_account_storage",
        "Cannot access local accounts.",
    )
}

fn busy() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "local_account_busy",
        "Another local account operation is in progress.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_workspace_rejects_remote_insecure_and_ambiguous_origins() {
        assert!(local_origin("https://localhost:14742"));
        for origin in [
            "https://relay.example",
            "http://localhost:14742",
            "https://localhost.evil",
            "https://forged@localhost:14742",
            "https://localhost:14742/admin",
            "https://localhost?other=1",
        ] {
            assert!(!local_origin(origin), "{origin}");
        }
    }
}
