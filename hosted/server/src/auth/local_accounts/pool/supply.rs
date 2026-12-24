//! Opt-in account supplier. The inference worker still owns key admission,
//! holds, route claims and settlement. Only the control process holds the grant.
pub(super) mod images;
mod price;
mod publication;
mod roster;
pub(super) use publication::Batch;
#[cfg(test)]
mod publication_test;

use super::{
    Account, App, Store, Workspace, authorize, changed, http, invalid, member_rules, not_found,
    now_ms, sale_pricing, storage_error,
};
use crate::inference::account_dispatch;
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::BTreeSet,
    net::SocketAddr,
    sync::{Arc, Weak},
    time::Duration,
};
use tower::ServiceExt;
use uuid::Uuid;
use zenith_relay_core::{
    ProtocolFeature, WireApi,
    gateway::hosted::{HOSTED_TEXT_BODY_BYTES, HostedTextRequest},
    is_hosted_model_id, is_image_model_id, model_id_key,
    model_metadata::ModelMetadataCatalog,
    pricing::{PricingCatalog, PricingCatalogLoader},
};
use zeroize::Zeroizing;

pub(in crate::auth::local_accounts) struct Bridge {
    runtime: PgPool,
    origin: String,
    endpoint: String,
    server_signer: Option<hmac::Key>,
    pub(super) publishing: tokio::sync::Mutex<Option<CatalogSync>>,
}

pub(super) struct CatalogSync {
    metadata: Weak<ModelMetadataCatalog>,
    models: BTreeSet<String>,
}

#[derive(PartialEq, Serialize)]
pub(super) struct Proposal {
    source: Uuid,
    protocol: WireApi,
    revision: Uuid,
    terms: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_terms: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reprice {
    item: Uuid,
    revision: String,
    timing: Option<crate::auth::catalog::publications::PriceTiming>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    account: Uuid,
    expected_revision: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct Activation {
    operation_id: Uuid,
    account: Uuid,
    model: String,
    expected_revision: Uuid,
    expected_access: String,
    included_capacity: bool,
    use_price: Option<Reprice>,
    peers: Option<Vec<Peer>>,
}

pub(super) fn opaque_id(key: &hmac::Key, purpose: &str, data: &str) -> Uuid {
    let tag = hmac::sign(key, format!("{purpose}\0{data}").as_bytes());
    Uuid::from_slice(&tag.as_ref()[..16]).expect("128-bit ID")
}

// Only features understood by both Hosted HTTP and the account adapter.
// A missing or stale reference cannot authorize a new request shape.
fn http_features(metadata: &ModelMetadataCatalog, model: &str) -> BTreeSet<ProtocolFeature> {
    use ProtocolFeature::{FunctionTools, Images, Reasoning, ToolChoice};
    metadata
        .current_text_features(model)
        .into_iter()
        .filter(|feature| matches!(feature, Images | FunctionTools | ToolChoice | Reasoning))
        .collect()
}

impl Bridge {
    pub(super) fn is_server(&self) -> bool {
        self.server_signer.is_some()
    }

    pub(in crate::auth::local_accounts) fn server(
        runtime: PgPool,
        origin: String,
        endpoint: String,
        signer: hmac::Key,
    ) -> Self {
        Self {
            runtime,
            origin,
            endpoint,
            server_signer: Some(signer),
            publishing: Default::default(),
        }
    }

    #[cfg(any(test, feature = "local-account-workspace"))]
    pub(in crate::auth::local_accounts) fn new(
        runtime: PgPool,
        origin: String,
        address: SocketAddr,
    ) -> Self {
        Self {
            runtime,
            origin,
            endpoint: format!("http://{address}/v1"),
            server_signer: None,
            publishing: Default::default(),
        }
    }

    fn source(&self, key: &hmac::Key, row: &Account, model: &str) -> Uuid {
        let op = &row.operating;
        opaque_id(
            key,
            "source",
            &format!(
                "{}\0{}\0{}\0{model}",
                self.endpoint, op.binding, op.revision
            ),
        )
    }

    // The runtime selects the executor for the selected login. All account
    // executors accept Responses; native Images have a separate meter and lane.
    pub(super) fn text_entry(model: &str) -> bool {
        is_hosted_model_id(model) && !is_image_model_id(model)
    }

    fn supported_models(row: &Account) -> impl Iterator<Item = &str> {
        member_rules::models(row).filter(|model| Self::text_entry(model))
    }

    pub(super) fn supports(row: &Account, model: &str) -> bool {
        Self::supported_models(row).any(|name| name == model)
    }

    // The owner sees a live catalog; public readers see only registered models.
    // Project the same order at startup and on catalog changes, not on rotation.
    async fn sync_catalog(
        &self,
        workspace: &Workspace,
        last: &mut Option<CatalogSync>,
    ) -> http::ResponseResult<()> {
        let metadata = super::catalog::metadata(&workspace.pool);
        let models = {
            let store = workspace.store.lock().map_err(|_| storage_error())?;
            store
                .accounts
                .iter()
                .filter(|row| row.trash.is_none() && row.operating.in_pool)
                .flat_map(Self::supported_models)
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        };
        let revision = Arc::downgrade(&metadata);
        if last
            .as_ref()
            .is_some_and(|prev| prev.metadata.ptr_eq(&revision) && prev.models == models)
        {
            return Ok(());
        }
        if !models.is_empty() {
            let catalog = metadata
                .order_model_ids(&models)
                .into_iter()
                .map(|model| {
                    json!({"model":model,"publisher":super::catalog::publisher(&metadata, &model),
                    "http_features":http_features(&metadata, &model)})
                })
                .collect::<Vec<_>>();
            sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
                .bind(&self.origin)
                .bind(Value::Array(catalog))
                .execute(&self.runtime)
                .await
                .map_err(|_| storage_error())?;
        }
        *last = Some(CatalogSync {
            metadata: revision,
            models,
        });
        Ok(())
    }

    pub(super) fn proposal(
        &self,
        store: &Store,
        row: &Account,
        model: &str,
        group: &str,
        pricing: Option<&PricingCatalog>,
    ) -> Option<Proposal> {
        let key = store.supply_key();
        let source = self.source(&key, row, model);
        let fallback = store
            .model_order
            .sale_discounts
            .for_model(&model_id_key(model), group);
        let rules = &row.operating.member_rules;
        let now = now_ms();
        if !store.auth.account(row.method) || !Self::supports(row, model) {
            return None;
        }
        let protocol = WireApi::Responses;
        let terms = price::terms(
            &rules.sale_pricing,
            &fallback,
            model,
            pricing,
            now,
            protocol,
        )?;
        // A configured catalog discount defines the first customer tariff.
        // Keep the source's own quote for explicit repricing in its card.
        let model_terms = fallback
            .discount_bps
            .and_then(|_| {
                price::terms(
                    &Default::default(),
                    &fallback,
                    model,
                    pricing,
                    now,
                    protocol,
                )
            })
            .filter(|shared| *shared != terms);
        let initial = model_terms.as_ref().unwrap_or(&terms);
        let revision = opaque_id(
            &key,
            "price",
            &format!(
                "{source}\0{protocol:?}\0{}\0{}\0{terms}\0{initial}",
                store.model_order.revision, rules.revision
            ),
        );
        Some(Proposal {
            source,
            protocol,
            revision,
            terms,
            model_terms,
        })
    }
}

fn unavailable() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "account_route_unavailable",
        "No available account route for this model.",
    )
}

#[cfg(test)]
fn membership(workspace: &Workspace, store: &Store) -> (Vec<Uuid>, Vec<Uuid>) {
    let Some(bridge) = &workspace.pool.supply else {
        return Default::default();
    };
    let members = roster::snapshot(bridge, store, &workspace.pool.member_statuses())
        .unwrap_or_else(|_| panic!("invalid roster"));
    (
        members
            .iter()
            .flat_map(|m| m.routes.values().copied())
            .collect(),
        members.into_iter().flat_map(|m| m.ready).collect(),
    )
}

pub(in crate::auth::local_accounts) async fn renew(
    workspace: &Workspace,
) -> http::ResponseResult<()> {
    let Some(bridge) = &workspace.pool.supply else {
        return Ok(());
    };
    // Serialize snapshots so an older heartbeat can't undo a just-saved edit.
    let mut catalog = bridge.publishing.lock().await;
    if workspace
        .store
        .lock()
        .map_err(|_| storage_error())?
        .pending
        .is_some()
    {
        return Err(changed().into());
    }
    // Acquire a pooled connection only when the new roster is ready to write.
    roster::publish(bridge, workspace, &bridge.runtime).await?;
    images::renew(bridge, workspace).await?;
    bridge.sync_catalog(workspace, &mut catalog).await
}

struct Dispatch {
    router: Router,
    key: Zeroizing<String>,
}

fn authenticate(workspace: &Workspace, headers: &HeaderMap, body: &[u8]) -> Option<(Uuid, Uuid)> {
    verify_request(workspace, headers, body, account_dispatch::verify)
}

fn verify_request(
    workspace: &Workspace,
    headers: &HeaderMap,
    body: &[u8],
    verify: impl FnOnce(&hmac::Key, &str, &[u8]) -> Option<(Uuid, Uuid)>,
) -> Option<(Uuid, Uuid)> {
    if headers.contains_key(header::ORIGIN)
        || headers.contains_key(header::UPGRADE)
        || headers.contains_key(header::COOKIE)
        || headers.get_all(header::AUTHORIZATION).iter().count() != 1
    {
        return None;
    }
    let token = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let bridge = workspace.pool.supply.as_ref()?;
    if let Some(key) = &bridge.server_signer {
        return verify(key, token, body);
    }
    verify(&workspace.store.lock().ok()?.supply_key(), token, body)
}

enum BoundRoute {
    Ready(Dispatch),
    Waiting,
}

fn bound_route(workspace: &Workspace, source: Uuid, model: &str) -> Option<BoundRoute> {
    let bridge = workspace.pool.supply.as_ref()?;
    let store = workspace.store.lock().ok()?;
    let signing = store.supply_key();
    let row = store
        .accounts
        .iter()
        .find(|row| bridge.source(&signing, row, model) == source)?;
    let model_key = model_id_key(model);
    let now = now_ms();
    if store
        .pending
        .as_ref()
        .is_some_and(|edit| edit.blocks(row.id))
        || !store.auth.account(row.method)
        || !Bridge::supports(row, model)
        || !super::can_dispatch(row, now)
        || !sale_pricing::configured(&store, row, &model_key)
    {
        return None;
    }
    {
        let live = workspace.pool.live.lock().ok()?;
        let key = live.dispatch_keys.get(&row.id)?;
        if live.bindings.get(&row.id) != Some(&super::binding(row)) {
            return None;
        }
        if live.runtime.account_text_ready_for_secret(
            key,
            &row.operating.binding.to_string(),
            model,
            now,
        ) {
            return Some(BoundRoute::Ready(Dispatch {
                router: live.router.clone(),
                key: key.clone(),
            }));
        }
    }
    // A waiting member can be enrolled but must never yield dispatch material.
    let runtime = workspace.pool.member_statuses();
    (sale_pricing::can_bind(&store, row, &model_key, &runtime, now)
        && !sale_pricing::available(&store, row, &model_key, &runtime, now))
    .then_some(BoundRoute::Waiting)
}

fn resolve(workspace: &Workspace, source: Uuid, model: &str) -> Option<Dispatch> {
    match bound_route(workspace, source, model)? {
        BoundRoute::Ready(dispatch) => Some(dispatch),
        BoundRoute::Waiting => None,
    }
}

impl Dispatch {
    async fn send(self, body: &[u8]) -> Response {
        self.post("/v1/responses", body.to_vec()).await
    }

    async fn post(self, uri: &'static str, body: Vec<u8>) -> Response {
        // This in-process handoff has no HTTP client to set Host. Never pass
        // through the caller's authority, session or provider headers.
        let request = Request::post(uri)
            .header(header::HOST, "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.key.as_str()),
            )
            .body(Body::from(body))
            .expect("generated credential");
        self.router
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {})
    }
}

async fn responses(State(workspace): State<Arc<Workspace>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let raw = match tokio::time::timeout(
        Duration::from_secs(5),
        to_bytes(body, HOSTED_TEXT_BODY_BYTES),
    )
    .await
    {
        Ok(Ok(raw)) => raw,
        Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    let Some((source, attempt)) = authenticate(&workspace, &parts.headers, &raw) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(text) = HostedTextRequest::parse(&parts.uri, &raw) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(bridge) = &workspace.pool.supply else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if text.wire != WireApi::Responses
        || (!text.http_features().is_empty()
            && !text.http_features().is_subset(&http_features(
                &super::catalog::metadata(&workspace.pool),
                &text.model,
            )))
        || !matches!(
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.consume_local_account_send($1,$2,$3)",
            )
            .bind(&bridge.origin)
            .bind(source)
            .bind(attempt)
            .fetch_one(&bridge.runtime)
            .await,
            Ok(true)
        )
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(route) = resolve(&workspace, source, &text.model) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    route.send(text.body()).await
}

pub(in crate::auth::local_accounts) fn start(
    workspace: &Arc<Workspace>,
    listener: impl axum::serve::Listener<Addr = SocketAddr>,
) {
    let router = Router::new()
        .route("/v1/responses", post(responses))
        .route(crate::inference::images::account::PATH, post(images::send))
        .with_state(workspace.clone());
    let workspace = Arc::downgrade(workspace);
    tokio::spawn(async move {
        let pulse = async {
            while let Some(workspace) = workspace.upgrade() {
                // Loss of the database or listener expires all account leases.
                let _ = renew(&workspace).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        };
        tokio::select! {
            _ = axum::serve(listener, router) => (),
            _ = pulse => (),
        }
    });
}

pub(in crate::auth::local_accounts) async fn activate(
    State(s): State<App>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Activation>,
) -> http::ResponseResult {
    let (workspace, tag) = authorize(&s, &headers, true).await?;
    publication::apply(&s, &workspace, &headers, &tag, &input).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::local_accounts::{
        pool::{
            Pool, catalog,
            tests::{MODEL, account},
        },
        store::fixture_store,
    };
    use std::sync::Mutex;

    #[tokio::test]
    async fn group_price_is_shared_while_each_source_keeps_its_own_quote() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let db = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(Default::default());
        let bridge = Bridge::new(
            db,
            "https://localhost:1443".into(),
            "127.0.0.1:12345".parse().unwrap(),
        );
        let mut row = account(&store);
        let mut pricing = PricingCatalog::from_litellm_payload(&json!({
            (format!("openai/{MODEL}")): {
                "litellm_provider":"openai", "input_cost_per_token":8e-6, "output_cost_per_token":40e-6,
                "cache_read_input_token_cost":4e-7,
                "cache_creation_input_token_cost":10e-6,
                "cache_creation_input_token_cost_above_12hr":20e-6,
                "cache_creation_input_token_cost_above_12hr_above_272k_tokens":33e-6
            }
        }), None, Some(now_ms()), false).unwrap();
        store
            .model_order
            .sale_discounts
            .groups
            .insert("openai".into(), 9750);
        let standard = bridge
            .proposal(&store, &row, MODEL, "openai", Some(&pricing))
            .unwrap();
        assert_eq!(standard.terms["input"], "0.200000000000");
        assert_eq!(standard.terms["cached"], "0.010000000000");
        assert_eq!(standard.terms["output"], "1.000000000000");
        assert_eq!(standard.terms["short"], "0.250000000000");
        assert_eq!(standard.terms["long"], "0.500000000000");
        assert_eq!(
            standard.terms["bands"][0]["rates"]["long"],
            "0.825000000000"
        );
        row.operating.member_rules.sale_pricing.discount_bps = Some(5000);
        let custom = bridge
            .proposal(&store, &row, MODEL, "openai", Some(&pricing))
            .unwrap();
        assert_eq!(custom.terms["input"], "4.000000000000");
        assert_eq!(custom.model_terms.as_ref(), Some(&standard.terms));
        store
            .model_order
            .sale_discounts
            .groups
            .insert("openai".into(), 9000);
        let changed = bridge
            .proposal(&store, &row, MODEL, "openai", Some(&pricing))
            .unwrap();
        assert_ne!(custom.revision, changed.revision);
        assert_eq!(custom.terms, changed.terms);
        pricing.stale = true;
        assert!(
            bridge
                .proposal(&store, &row, MODEL, "openai", Some(&pricing))
                .is_none()
        );
    }

    #[tokio::test]
    async fn scoped_supplier_rejects_pool_key_wrong_model_and_paused_or_replaced_grant() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = account(&store);
        row.operating.in_pool = true;
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let db = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(Default::default());
        let bridge = Bridge::new(
            db,
            "https://localhost:1443".into(),
            "127.0.0.1:12345".parse().unwrap(),
        );
        let pool = Pool::with_supply(store.clone(), Some(bridge)).unwrap();
        let workspace = Arc::new(Workspace {
            pool,
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        catalog::enable_fixture_model(&workspace, MODEL);
        let headers = |secret: &str| {
            let mut h = HeaderMap::new();
            h.insert(
                header::AUTHORIZATION,
                format!("Bearer {secret}").parse().unwrap(),
            );
            h
        };
        let (source, secret) = {
            let store = workspace.store.lock().unwrap();
            let (configured, routes) = membership(&workspace, &store);
            assert_eq!(configured, routes);
            assert_eq!(routes.len(), 1);
            (
                routes[0],
                account_dispatch::credential(&store.supply_key(), routes[0]),
            )
        };
        let attempt = Uuid::new_v4();
        let body = json!({"model":MODEL,"input":"fixture","max_output_tokens":10}).to_string();
        let parsed =
            HostedTextRequest::parse(&"/v1/responses".parse().unwrap(), body.as_bytes()).unwrap();
        let proof = account_dispatch::sign(&secret, source, attempt, body.as_bytes()).unwrap();
        let auth = headers(&proof);
        assert!(!proof.contains(&*secret));
        assert!(authenticate(&workspace, &headers(&workspace.pool.key), parsed.body()).is_none());
        assert!(authenticate(&workspace, &headers(&secret), parsed.body()).is_none());
        assert!(authenticate(&workspace, &auth, b"{}").is_none());
        assert_eq!(
            authenticate(&workspace, &auth, parsed.body()),
            Some((source, attempt))
        );
        // The real gateway must accept the internal Host and credential and
        // reach JSON parsing, without ever contacting an upstream.
        let route = resolve(&workspace, source, MODEL).unwrap();
        assert_eq!(route.send(b"{").await.status(), StatusCode::BAD_REQUEST);
        assert!(resolve(&workspace, source, "wrong").is_none());
        let mut request = axum::http::Request::post("/v1/responses")
            .body(Body::from(
                json!({"model":"wrong","input":"fixture","max_output_tokens":10}).to_string(),
            ))
            .unwrap();
        *request.headers_mut() = auth.clone();
        assert_eq!(
            responses(State(workspace.clone()), request).await.status(),
            StatusCode::UNAUTHORIZED
        );
        workspace.store.lock().unwrap().accounts[0]
            .operating
            .enabled = false;
        assert!(resolve(&workspace, source, MODEL).is_none());
        {
            use zenith_relay_core::accounts::{AccountAuthState, ReauthReason};
            let mut store = workspace.store.lock().unwrap();
            assert_eq!(membership(&workspace, &store), (vec![], vec![]));
            store.accounts[0].operating.enabled = true;
            store.accounts[0].operating.auth =
                AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant);
            assert_eq!(membership(&workspace, &store), (vec![source], vec![]));
            store.accounts[0].operating.auth = AccountAuthState::Active;
            let bridge = workspace.pool.supply.as_ref().unwrap();
            let runtime = workspace.pool.member_statuses();
            let before = roster::snapshot(bridge, &store, &runtime).unwrap()[0].physical;
            store.accounts[0].operating.binding = Uuid::new_v4();
            let after = roster::snapshot(bridge, &store, &runtime).unwrap();
            assert_eq!(after[0].physical, before);
            assert_ne!(after[0].routes[MODEL], source);
        }
        assert!(resolve(&workspace, source, MODEL).is_none());
    }
}
