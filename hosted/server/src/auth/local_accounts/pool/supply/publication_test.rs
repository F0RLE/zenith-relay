use super::*;
use crate::{
    auth::{
        self,
        local_accounts::{
            pool::{
                Pool,
                tests::{MODEL, account, native_account},
            },
            store::fixture_store,
        },
    },
    config::Config,
    db,
    test_cluster::Cluster,
    vault::Vault,
};
use std::sync::Mutex;
use zenith_relay_core::providers::chatgpt::OAuthClientKind;

const ORIGIN: &str = "https://localhost:14742";
const SECOND: &str = "another-local-model";

#[test]
fn account_features_require_the_exact_model_and_current_reference() {
    let mut metadata = ModelMetadataCatalog::from_models_dev_json(
        r#"{"example/vision":{"modalities":{"input":["text","image","audio","pdf"]},
            "tool_call":true,"tool_choice":true,"reasoning":true},
            "example/plain":{"tool_call":false,"tool_choice":true}}"#,
    )
    .unwrap();
    let features = http_features(&metadata, "vision");
    assert_eq!(
        json!(features),
        json!(["images", "function_tools", "tool_choice", "reasoning"])
    );
    assert!(http_features(&metadata, "vision-copy").is_empty());
    assert!(http_features(&metadata, "plain").is_empty());
    metadata.stale = true;
    assert!(http_features(&metadata, "vision").is_empty());
}

struct Owner {
    router: Router,
    headers: HeaderMap,
}

impl Owner {
    async fn call(&self, path: &str, body: Option<Value>, expected: StatusCode) -> Value {
        let uri = format!("/api/hosted/v1/admin/local-accounts/{path}");
        let uri = uri.trim_end_matches('/');
        let mut req = match body {
            Some(data) if path == "sale-pricing" => {
                Request::put(uri).body(Body::from(data.to_string()))
            }
            Some(data) => Request::post(uri).body(Body::from(data.to_string())),
            None => Request::get(uri).body(Body::empty()),
        }
        .unwrap();
        *req.headers_mut() = self.headers.clone();
        let response = self.router.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let data = if status == StatusCode::NO_CONTENT {
            Value::Null
        } else {
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                .unwrap_or_else(|e| panic!("{path}: unexpected {status} response: {e}"))
        };
        assert_eq!(status, expected, "{path}: {}", data["error"]["code"]);
        data
    }

    async fn quote(&self, model: &str) -> Value {
        let path = format!("sale-pricing?model={model}");
        let mut response = self.call(&path, None, StatusCode::OK).await;
        response["data"]["accounts"][0].take()
    }

    async fn check_catalog_receipts(&self, revision: Uuid) {
        let operation = Uuid::new_v4();
        let mut access = json!({
            "expected_revision": revision, "operation_id": operation,
            "models": [MODEL, SECOND], "enabled": true
        });
        let first = self
            .call("model-access", Some(access.clone()), StatusCode::OK)
            .await;
        let granted = &first["data"]["revision"];
        assert_ne!(granted, &json!(revision));
        let read = async |id| {
            self.call(&format!("operations/{id}"), None, StatusCode::OK)
                .await["data"]
                .clone()
        };
        assert_eq!(
            read(operation).await,
            json!({
                "operation_id": operation, "status": "applied", "model_revision": granted
            })
        );
        access["models"] = json!([SECOND, MODEL]);
        let replay = self
            .call("model-access", Some(access.clone()), StatusCode::OK)
            .await;
        assert_eq!(replay["data"], first["data"]);
        access["enabled"] = json!(false);
        self.call("model-access", Some(access), StatusCode::CONFLICT)
            .await;
        let discount = Uuid::new_v4();
        let change = json!({
            "expected_revision": granted, "operation_id": discount,
            "scope": {"model": SECOND}, "discount_bps": 2000
        });
        let saved = self
            .call("sale-pricing", Some(change.clone()), StatusCode::OK)
            .await;
        assert_eq!(saved["data"]["discounts"]["models"][SECOND], 2000);
        let updated = &saved["data"]["revision"];
        assert_ne!(updated, granted);
        assert_eq!(read(discount).await["model_revision"], *updated);
        assert_eq!(
            read(operation).await,
            json!({"operation_id": operation,"status": "applied"})
        );
        let clear = json!({
            "expected_revision": updated, "scope": {"model": SECOND}, "discount_bps": null
        });
        self.call("sale-pricing", Some(clear), StatusCode::OK).await;
        self.call("sale-pricing", Some(change), StatusCode::CONFLICT)
            .await;
        assert!(self.quote(SECOND).await["discount_bps"].is_null());
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_switch_publishes_without_contacting_the_supplier_or_a_qualifier() {
    publication(ORIGIN, false, CapacityCase::OneModel).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn server_owner_publishes_and_renews_without_the_api_vault_or_local_tools() {
    publication("https://relay.example", true, CapacityCase::OneModel).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn one_account_cannot_join_only_one_of_two_published_models() {
    publication("https://relay.example", true, CapacityCase::OneAccount).await;
}

enum CapacityCase {
    OneModel,
    OneAccount,
}

// Let the owner take a quote, then advance only the publication revision
// before the inventory writer takes the same lock. An access-only check
// would incorrectly accept this batch.
async fn race_tariff(boot: &sqlx::PgPool, workspace: &Workspace, owner: &Owner, attempt: &Value) {
    let mut tx = boot.begin().await.unwrap();
    sqlx::query(
        "SELECT relay_hosted.lock_model_publication_plan(c,$1)
         FROM relay_hosted.service_control c",
    )
    .bind(MODEL)
    .execute(&mut *tx)
    .await
    .unwrap();
    let advance = async {
        while workspace.store.lock().unwrap().pending_ticket().is_none() {
            tokio::task::yield_now().await;
        }
        let inserted = sqlx::query(
            "INSERT INTO relay_hosted.text_publication_revisions
                 (installation_id,model,revision,terms_offer_id,enabled,recorded_at)
             SELECT installation_id,model,revision+1,terms_offer_id,enabled,clock_timestamp()
             FROM relay_hosted.text_publication_revisions
             WHERE model=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(MODEL)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(inserted.rows_affected(), 1);
        tx.commit().await.unwrap();
    };
    let request = owner.call("membership", Some(attempt.clone()), StatusCode::CONFLICT);
    let ((), rejected) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(advance, request)
    })
    .await
    .expect("membership did not reach the publication barrier");
    assert_eq!(rejected["error"]["code"], "local_account_changed");
    let store = workspace.store.lock().unwrap();
    assert!(store.pending_ticket().is_none());
    assert!(!store.accounts[2].operating.in_pool);
    assert_eq!(store.saved_membership(store.accounts[2].id), Some(false));
}

async fn fill_to_one_free_slot(boot: &sqlx::PgPool) {
    // A historical observation without a current generation no longer uses
    // space. Fill with distinct checked, not-yet-admitted API routes instead.
    let sources: Vec<Uuid> = sqlx::query_scalar(
        "SELECT gen_random_uuid() FROM generate_series(1,127-(SELECT count(*) FROM relay_hosted.text_route_slots))",
    )
    .fetch_all(boot)
    .await
    .unwrap();
    sqlx::query(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/synthetic_provider_slots.sql"
    )))
    .bind(&sources)
    .execute(boot)
    .await
    .unwrap();
    sqlx::query(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/checked_provider_routes.sql"
    )))
    .bind(&sources)
    .execute(boot)
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.text_route_slots")
            .fetch_one(boot)
            .await
            .unwrap(),
        127
    );
}

async fn publication(origin: &str, server: bool, capacity: CapacityCase) {
    let cluster = Cluster::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut settings =
        include_str!("../../../../../config.example.toml").replace("http://localhost:1443", origin);
    if server {
        settings = settings
            .replace(
                "admin_rp_id = \"localhost\"",
                "admin_rp_id = \"relay.example\"",
            )
            .replace(
                "[server]",
                &format!("[server]\naccount_supply_port = {}", address.port()),
            );
    }
    let config = Config::parse(&settings).unwrap();
    let (boot, mut state, token) =
        auth::tests::owner_state(&cluster, config, Default::default(), None).await;
    db::enable_runtime_workspace(&boot, origin).await.unwrap();
    db::configure_account_supply(&boot, &Config::parse(&settings).unwrap().server)
        .await
        .unwrap();
    let (bridge, proxy_vault) = if server {
        let endpoint = crate::account_link::endpoint(address.port());
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[84; 32]);
        (
            Bridge::server(state.pool.clone(), origin.into(), endpoint, key),
            None,
        )
    } else {
        (
            Bridge::new(state.pool.clone(), origin.into(), address),
            Some(Vault::local_fixture(&cluster, &boot, origin).await),
        )
    };
    let mut store = if server {
        let dir = cluster.temp.path().join("accounts");
        let web = cluster.temp.path().join("site");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let open = || Store::open(origin, &dir, &web).unwrap();
        let store = open();
        store
            .bind_server(&state.pool, origin, &bridge.endpoint)
            .await
            .unwrap();
        assert!(Store::open(origin, &dir, &web).is_err());
        drop(store);
        let store = open();
        store
            .bind_server(&state.pool, origin, &bridge.endpoint)
            .await
            .unwrap();
        let other = fixture_store(cluster.temp.path());
        assert!(
            other
                .bind_server(&state.pool, origin, &bridge.endpoint)
                .await
                .is_err()
        );
        store
    } else {
        fixture_store(cluster.temp.path())
    };
    let price = json!({"tiers":{"standard":{"0":{"input":200000,"cacheRead":0,"output":1000000}}}});
    for n in 0..4 {
        let mut row = if server && n < 2 {
            let method = if n == 0 {
                OAuthClientKind::Codex
            } else {
                OAuthClientKind::ExcelBps
            };
            let mut row = native_account(&store, method, "fixture", "http://127.0.0.1:1");
            row.operating.proxy = None;
            row
        } else {
            let mut row = account(&store);
            let registration = row.registration.as_mut().unwrap();
            registration.subject = row.id.to_string();
            row.identity = registration.identity_key();
            row
        };
        row.operating.in_pool = n < 2;
        if n == 2 && matches!(capacity, CapacityCase::OneModel) {
            // No fresh evidence for this cap: membership is authorized, serving is not.
            row.operating
                .quota_limits
                .set_basis_points(
                    zenith_relay_core::quota::AccountQuotaWindow::FiveHours,
                    5000,
                )
                .unwrap();
        }
        let both = n < 2 || n == 2 && matches!(capacity, CapacityCase::OneAccount);
        row.operating.models = Some(if both {
            vec![MODEL.into(), SECOND.into()]
        } else {
            vec![MODEL.into()]
        });
        // The last member has no saved price or fresh price reference.
        if n < 3 {
            row.operating.member_rules.sale_pricing = serde_json::from_value(json!({
                "models":{(MODEL):price,(SECOND):price}
            }))
            .unwrap();
        }
        store.accounts.push(row);
    }
    let join = json!({"accounts":[
        {"id":store.accounts[2].id,"revision":store.accounts[2].operating.revision},
        {"id":store.accounts[3].id,"revision":store.accounts[3].operating.revision}
    ],"in_pool":true});
    let revision = store.model_order.revision;
    let mut rotation = super::super::rotation::inventory(&store.accounts, &store.routes)
        .reconcile(store.pool_routing.as_ref());
    rotation.members[0].requests_per_minute = 1;
    store.pool_routing = Some(rotation);
    let store = Arc::new(Mutex::new(store));
    let pool = Pool::with_supply(store.clone(), Some(bridge))
        .unwrap()
        .with_probe_reader(|row, _, _, _| {
            super::super::Probe::Models(Ok(row.operating.models.clone().unwrap()))
        });
    let admin = state.auth.as_mut().unwrap();
    admin.local_accounts = Some(Arc::new(Workspace {
        pool,
        store,
        work: Mutex::default(),
        proxy_vault,
    }));
    let workspace = admin.local_accounts.as_ref().unwrap().clone();
    let mut headers = HeaderMap::new();
    headers.insert(header::ORIGIN, origin.parse().unwrap());
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(
        header::COOKIE,
        format!("{}={}", auth::SESSION, hex::encode(token.as_ref()))
            .parse()
            .unwrap(),
    );
    headers.insert(
        "x-relay-csrf",
        hex::encode(admin.csrf_tag(&token).as_ref())
            .parse()
            .unwrap(),
    );
    let state = Arc::new(state);
    let owner = Owner {
        router: auth::local_accounts::routes(origin)
            .route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                auth::desktop_auth::protect,
            ))
            .with_state(state),
        headers,
    };
    let inventory = owner.call("", None, StatusCode::OK).await;
    let connectors = inventory["data"]["account_connectors"].as_array().unwrap();
    assert_eq!(
        connectors[0]["id"],
        if server {
            "openai.siwc"
        } else {
            "openai.codex"
        }
    );
    let items = inventory["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(
        items.iter().filter(|item| item["in_pool"] == true).count(),
        2
    );
    for item in items {
        assert!(
            connectors
                .iter()
                .any(|entry| entry["id"] == item["connector_id"]
                    && entry["oauthClientKind"] == item["method"])
        );
        if server {
            assert_eq!(item["exportable"], false);
        }
    }
    // A browser owner may manage published inventory, not start a provider
    // sign-in. The signed request's connector validation is tested in auth.
    let denied = owner
        .call(
            "sign-in",
            Some(json!({"connector_id":"google.fixture","method":"codex"})),
            StatusCode::FORBIDDEN,
        )
        .await;
    assert_eq!(denied["error"]["code"], "trusted_desktop_required");
    if server {
        assert!(!cluster.temp.path().join("accounts/pool.key").exists());
        for path in [
            "auth/customer/local",
            "local-pool/v1/responses",
            "admin/local-accounts/export",
            "admin/local-accounts/import",
        ] {
            let req = Request::post(format!("/api/hosted/v1/{path}"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                owner.router.clone().oneshot(req).await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
        }
    }
    let publish = async {
        assert_eq!(owner.quote(MODEL).await["supply_block"], "disabled");
        owner.check_catalog_receipts(revision).await;
        renew(&workspace).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.local_account_supply")
                .fetch_one(&boot)
                .await
                .unwrap(),
            0
        );
        let activate = async |model: &str| {
            let path = format!("sale-pricing?model={model}");
            let prices = owner.call(&path, None, StatusCode::OK).await;
            let quotes = &prices["data"]["accounts"];
            json!({
                "operation_id":Uuid::new_v4(), "account":quotes[0]["id"], "model":model,
                "expected_revision":quotes[0]["supply"]["revision"], "expected_access":"0","included_capacity":true,
                "peers":[{"account":quotes[1]["id"], "expected_revision":quotes[1]["supply"]["revision"]}]
            })
        };
        let quote = owner.quote(MODEL).await;
        assert_eq!(quote["supply"]["terms"]["input"], "0.200000000000");
        let operation = activate(MODEL).await;
        for row in owner
            .call(&format!("sale-pricing?model={MODEL}"), None, StatusCode::OK)
            .await["data"]["accounts"]
            .as_array()
            .unwrap()
        {
            let source = serde_json::from_value(row["supply"]["source"].clone()).unwrap();
            assert!(
                resolve(&workspace, source, MODEL).is_some(),
                "published candidate must pass preflight"
            );
        }
        let mut stale = operation.clone();
        stale["peers"][0]["expected_revision"] = json!(Uuid::new_v4());
        owner
            .call("supply", Some(stale), StatusCode::CONFLICT)
            .await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.local_account_supply")
                .fetch_one(&boot)
                .await
                .unwrap(),
            0
        );
        let result = owner
            .call("supply", Some(operation.clone()), StatusCode::OK)
            .await;
        assert_eq!(result["data"]["members"], 2);
        assert_eq!(result["data"]["source"], quote["supply"]["source"]);
        assert_eq!(result["data"]["operation_id"], operation["operation_id"]);
        let replay = owner.call("supply", Some(operation), StatusCode::OK).await;
        assert_eq!(replay["data"], result["data"]);
        assert_ne!(replay["meta"]["request_id"], result["meta"]["request_id"]);
        if server {
            let image = zenith_relay_core::IMAGE_API_MODEL;
            let edit = |enabled: bool, price: Option<u64>| {
                let revision = workspace.store.lock().unwrap().model_order.revision;
                json!({"expected_revision":revision,"models":[image],"enabled":enabled,"image_price_micro_usd":price})
            };
            let count = async || {
                sqlx::query_scalar::<_,i64>(
                "SELECT count(*) FROM relay_hosted.live_image_offers($1,clock_timestamp()) WHERE account_pool"
            ).bind(origin).fetch_one(&boot).await.unwrap()
            };
            owner
                .call("model-access", Some(edit(true, None)), StatusCode::CONFLICT)
                .await;
            owner
                .call(
                    "model-access",
                    Some(edit(true, Some(0))),
                    StatusCode::BAD_REQUEST,
                )
                .await;
            assert_eq!(count().await, 0);
            owner
                .call(
                    "model-access",
                    Some(edit(true, Some(32_000))),
                    StatusCode::OK,
                )
                .await;
            assert_eq!(count().await, 8);
            let image_quote = owner.quote(image).await;
            assert_eq!(image_quote["available"], true);
            assert_eq!(image_quote["image_price_micro_usd"], 32_000);
            assert!(
                image_quote.get("supply").is_none() && image_quote.get("supply_block").is_none()
            );
            owner
                .call(
                    "model-access",
                    Some(edit(true, Some(40_000))),
                    StatusCode::CONFLICT,
                )
                .await;
            assert_eq!(owner.quote(image).await["image_price_micro_usd"], 32_000);
            let source = sqlx::query_scalar::<_, Uuid>(
                "SELECT source_id FROM relay_hosted.account_image_pools",
            )
            .fetch_one(&boot)
            .await
            .unwrap();
            assert!(resolve(&workspace, source, image).is_none());
            assert!(images::resolve(&workspace, source, image).is_some());
            assert!(images::resolve(&workspace, source, MODEL).is_none());
            assert_eq!(
                images::resolve(&workspace, source, image)
                    .unwrap()
                    .post("/v1/images/generations", b"{".to_vec())
                    .await
                    .status(),
                StatusCode::BAD_REQUEST
            );
            for allowed in [false, true] {
                let account = owner.quote(image).await;
                let mut change = account["settings"].clone();
                change["action"] = json!("member_rules");
                change["changes"] = json!([{"model":image,"allowed":allowed}]);
                let settings = format!("{}/settings", account["id"].as_str().unwrap());
                owner
                    .call(&settings, Some(change), StatusCode::NO_CONTENT)
                    .await;
                assert_eq!(
                    images::resolve(&workspace, source, image).is_some(),
                    allowed
                );
                assert_eq!(count().await, if allowed { 8 } else { 0 });
                assert_eq!(owner.quote(image).await["allowed"], allowed);
                assert_eq!(owner.quote(MODEL).await["available"], true);
            }
            owner
                .call("model-access", Some(edit(false, None)), StatusCode::OK)
                .await;
            assert_eq!(count().await, 0);
            assert!(images::resolve(&workspace, source, image).is_none());
            owner
                .call("model-access", Some(edit(true, None)), StatusCode::OK)
                .await;
            assert_eq!(count().await, 8);
            assert_eq!(owner.quote(image).await["image_price_micro_usd"], 32_000);
            assert!(images::resolve(&workspace, source, image).is_some());
            owner
                .call("model-access", Some(edit(false, None)), StatusCode::OK)
                .await;
            owner
                .call(
                    "model-access",
                    Some(edit(true, Some(40_000))),
                    StatusCode::OK,
                )
                .await;
            assert_eq!(count().await, 8);
            assert!(images::resolve(&workspace, source, image).is_none());
            let mut changed = Config::parse(&settings).unwrap().server;
            changed.account_supply_port = Some(if address.port() == 14749 {
                14750
            } else {
                14749
            });
            assert!(db::configure_account_supply(&boot, &changed).await.is_err());
        }
        let windows = sqlx::query_as::<_, (i32, i32)>(
            "SELECT (policy->>'slots')::integer,coalesce((policy->>'rpm')::integer,0)
             FROM relay_hosted.local_account_rotation ORDER BY 2",
        )
        .fetch_all(&boot)
        .await
        .unwrap();
        assert_eq!(windows, [(4, 0), (4, 1)]);
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT (SELECT count(*) FROM relay_hosted.active_text_listings WHERE model=$1)=1
                AND (SELECT count(*) FROM relay_hosted.text_inventory WHERE model=$1 AND NOT isfinite(valid_until))=2
                AND NOT EXISTS(SELECT FROM relay_hosted.text_check_attempts)
                AND NOT EXISTS(SELECT FROM relay_hosted.text_requests)"
        ).bind(MODEL).fetch_one(&boot).await.unwrap());

        let profile = async |features: Value| {
            sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
                .bind(origin)
                .bind(json!([{"model":MODEL,"http_features":features}]))
                .execute(&boot)
                .await
                .unwrap();
            sqlx::query_scalar::<_, Value>("SELECT relay_hosted.text_http_profile(o)
                FROM relay_hosted.active_text_listings l JOIN relay_hosted.text_offers o ON o.id=l.id
                WHERE l.model=$1")
                .bind(MODEL).fetch_one(&boot).await.unwrap()
        };
        assert_eq!(
            profile(json!(["images", "function_tools", "other"])).await,
            json!({
                "formats":{"input":["text","image"],"output":["text"]},
                "relay_http_features":["images","function_tools"]
            })
        );
        assert_eq!(
            profile(json!(["tool_choice"])).await,
            json!({
                "formats":{"input":["text"],"output":["text"]},"relay_http_features":[]
            })
        );
        if matches!(capacity, CapacityCase::OneAccount) {
            owner
                .call("supply", Some(activate(SECOND).await), StatusCode::OK)
                .await;
            // The second model was published after the policy. Both aliases
            // share one minute; neither alias of the other card is affected.
            let mut tx = boot.begin().await.unwrap();
            sqlx::query(
                "INSERT INTO relay_hosted.member_minute_claims
                 SELECT capacity_key,true,1,now() FROM relay_hosted.local_account_rotation
                 WHERE policy->>'rpm'='1'",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let gates = sqlx::query_as::<_, (bool, bool)>(
                "SELECT p.policy ? 'rpm',relay_hosted.member_minute_full(a.source_id,now())
                 FROM relay_hosted.local_account_sources a JOIN relay_hosted.local_account_rotation p USING(capacity_key)
                 WHERE a.model IN ($1,$2) ORDER BY 1,2",
            )
            .bind(MODEL)
            .bind(SECOND)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            assert_eq!(
                gates,
                [(false, false), (false, false), (true, true), (true, true)]
            );
            tx.rollback().await.unwrap();
            let counts = async || {
                sqlx::query_as::<_, (i64, i64, i64)>(
                    "SELECT (SELECT count(*) FROM relay_hosted.text_inventory),
                            (SELECT count(*) FROM relay_hosted.local_account_supply),
                            (SELECT count(*) FROM relay_hosted.text_offers WHERE model IN ($1,$2))",
                )
                .bind(MODEL)
                .bind(SECOND)
                .fetch_one(&boot)
                .await
                .unwrap()
            };
            let attempt = json!({"accounts":[join["accounts"][0]],"in_pool":true});
            race_tariff(&boot, &workspace, &owner, &attempt).await;
            assert_eq!(counts().await, (4, 4, 2));
            fill_to_one_free_slot(&boot).await;
            assert_eq!(counts().await, (127, 4, 2));
            let rejected = owner
                .call("membership", Some(attempt), StatusCode::CONFLICT)
                .await;
            assert_eq!(rejected["error"]["code"], "account_supply_full");
            let flags = {
                let store = workspace.store.lock().unwrap();
                let row = &store.accounts[2];
                let live = workspace.pool.live.lock().unwrap();
                (
                    row.operating.in_pool,
                    store.saved_membership(row.id),
                    live.bindings.contains_key(&row.id),
                )
            };
            assert_eq!(
                (counts().await, flags),
                ((127, 4, 2), (false, Some(false), false))
            );
            return;
        }
        for _ in 0..2 {
            owner
                .call("membership", Some(join.clone()), StatusCode::NO_CONTENT)
                .await;
        }
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT (SELECT count(DISTINCT s.capacity_key) FROM relay_hosted.local_account_supply a
                JOIN relay_hosted.local_account_sources s USING(source_id) WHERE s.model=$1)=3
                AND (SELECT count(*) FROM relay_hosted.text_offers WHERE model=$1)=1"
        ).bind(MODEL).fetch_one(&boot).await.unwrap());
        let waiting = sqlx::query_as::<_, (Uuid, Uuid)>(
            "SELECT item,source_id FROM relay_hosted.local_account_supply
             WHERE configured AND relay_hosted.text_inventory_fenced(item)",
        )
        .fetch_all(&boot)
        .await
        .unwrap();
        assert_eq!(waiting.len(), 1);
        let (item, source) = waiting[0];
        assert!(resolve(&workspace, source, MODEL).is_none());
        let binding = {
            let mut store = workspace.store.lock().unwrap();
            assert!(store.accounts[3].operating.in_pool);
            let row = &mut store.accounts[2];
            row.operating.quota_limits = Default::default();
            row.operating.binding.to_string()
        };
        workspace
            .pool
            .runtime()
            .set_account_quota_limits(&binding, Default::default());
        renew(&workspace)
            .await
            .unwrap_or_else(|_| panic!("roster renewal failed"));
        assert!(resolve(&workspace, source, MODEL).is_some());
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT relay_hosted.text_inventory_fenced($1)
             AND (SELECT count(*) FROM relay_hosted.local_account_supply)=3
             AND (SELECT count(*) FROM relay_hosted.text_offers WHERE model=$2)=1"
            )
            .bind(item)
            .bind(MODEL)
            .fetch_one(&boot)
            .await
            .unwrap()
        );
        // With one slot left, a second two-account model must roll back BOTH
        // its listing and first binding when the second binding fails.
        fill_to_one_free_slot(&boot).await;
        let next = activate(SECOND).await;
        let rejected = owner.call("supply", Some(next), StatusCode::CONFLICT).await;
        assert_eq!(rejected["error"]["code"], "account_supply_full");
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS(SELECT FROM relay_hosted.text_inventory WHERE model=$1)
                AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_model_access WHERE model=$1)
                AND (SELECT count(*) FROM relay_hosted.local_account_supply)=3"
            )
            .bind(SECOND)
            .fetch_one(&boot)
            .await
            .unwrap()
        );
        // Expiry does not rebuild the runtime. Dispatch must close immediately;
        // the next heartbeat fences only that route, not the published tariff.
        workspace.store.lock().unwrap().accounts[2]
            .credential
            .as_mut()
            .unwrap()
            .expires_ms = Some(now_ms() - 1);
        assert!(resolve(&workspace, source, MODEL).is_none());
        renew(&workspace)
            .await
            .unwrap_or_else(|_| panic!("roster renewal failed after expiry"));
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT relay_hosted.text_inventory_fenced($1)
             AND (SELECT count(*) FROM relay_hosted.local_account_supply WHERE configured)=3
             AND (SELECT count(*) FROM relay_hosted.text_offers WHERE model=$2)=1"
            )
            .bind(item)
            .bind(MODEL)
            .fetch_one(&boot)
            .await
            .unwrap()
        );
    };
    tokio::select! {
        biased;
        _ = listener.accept() => panic!("publication contacted the account listener"),
        () = publish => {}
    }
}
