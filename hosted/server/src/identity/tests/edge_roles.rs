use super::*;
use crate::{auth, fixture_files, inference, outbound::OutboundPolicy, vault::Vault};
use cluster::Cluster;
use process::{Process, bundle};

#[path = "../../../tests/support/caddy.rs"]
mod caddy;
#[path = "../../../tests/support/process.rs"]
mod process;
#[path = "../../../tests/support/text_fixture_store.rs"]
mod text_store;
mod traffic;

struct Cabinet {
    session: String,
    csrf: String,
    space: Uuid,
}

struct Key {
    id: Uuid,
    bearer: String,
}

async fn data(req: reqwest::RequestBuilder) -> Value {
    let r = req.send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{}", r.url().path());
    r.json::<Value>().await.unwrap()["data"].take()
}

async fn expect(req: reqwest::RequestBuilder, status: u16) {
    let r = req.send().await.unwrap();
    assert_eq!(r.status().as_u16(), status, "{}", r.url().path());
}

fn uuid(v: &Value) -> Uuid {
    v.as_str().unwrap().parse().unwrap()
}

impl Cabinet {
    async fn login(site: &Site, method: &str, subject: &str) -> Self {
        let r = site.sign_in(method, subject).await;
        assert_eq!(location(&r), "/app/overview");
        let session = cookie(&r, SESSION);
        let account = site.account(&session).await;
        assert_eq!(account["owner_session_active"], false);
        Self {
            space: uuid(&account["workspace_id"]),
            csrf: account["csrf_token"].as_str().unwrap().into(),
            session,
        }
    }

    fn read(&self, site: &Site, path: &str) -> reqwest::RequestBuilder {
        site.get(path).header(header::COOKIE, &self.session)
    }

    fn mutation(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header(header::COOKIE, &self.session)
            .header("x-relay-csrf", &self.csrf)
    }

    async fn key(&self, site: &Site) -> Key {
        let v = data(self.mutation(new_key(site))).await;
        Key {
            id: uuid(&v["key"]["id"]),
            bearer: v["secret"].as_str().unwrap().into(),
        }
    }

    async fn assert_only_key(&self, site: &Site, key: &Key) {
        let keys = data(self.read(site, "keys")).await;
        let keys = keys["keys"].as_array().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(uuid(&keys[0]["id"]), key.id);
        assert!(keys[0].get("secret").is_none());
    }

    fn revoke(&self, site: &Site, id: Uuid) -> reqwest::RequestBuilder {
        self.mutation(
            site.client
                .delete(format!("{}{API}/keys/{id}", site.url))
                .header(header::ORIGIN, &site.url),
        )
    }
}

fn new_key(site: &Site) -> reqwest::RequestBuilder {
    site.post("keys")
        .json(&json!({"name":"Fixture","operation_id":Uuid::new_v4()}))
}

async fn owner_login(site: &Site, totp: &totp_rs::Totp) -> String {
    let begin = site.post("auth/admin/google/begin").send().await.unwrap();
    assert_eq!(begin.status(), StatusCode::OK);
    let attempt = cookie(&begin, "__Host-relay_owner_oidc");
    let value = begin.json::<Value>().await.unwrap();
    let auth = Url::parse(value["data"]["authorization_url"].as_str().unwrap()).unwrap();
    let p: HashMap<_, _> = auth.query_pairs().into_owned().collect();
    let code = format!("ok.{}.{}", p["code_challenge"], p["nonce"]);
    let callback = site
        .get("auth/admin/google/callback")
        .header(header::COOKIE, attempt)
        .query(&[("state", &p["state"]), ("code", &code)])
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .unwrap();
    assert_eq!(location(&callback), "/admin/login?identity=finish");
    let finish = site
        .post("auth/admin/identity/finish")
        .header(
            header::COOKIE,
            cookie(&callback, "__Host-relay_owner_oidc_finish"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(finish.status(), StatusCode::OK);
    let attempt = cookie(&finish, "__Host-relay_admin_attempt");
    assert_eq!(
        finish.json::<Value>().await.unwrap()["data"]["second_factor_required"],
        true
    );
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let verified = site
        .post("auth/admin/second-factor/verify")
        .header(header::COOKIE, attempt)
        .json(&json!({"code":totp.generate(timestamp.as_secs()).to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(verified.status(), StatusCode::OK);
    cookie(&verified, "__Host-relay_admin")
}

async fn owner_cabinet(
    site: &Site,
    mut personal: Cabinet,
    customer: &Cabinet,
    totp: &totp_rs::Totp,
) -> (Cabinet, Key) {
    let owner = owner_login(site, totp).await;
    expect(site.get("account").header(header::COOKIE, &owner), 401).await;
    expect(customer.read(site, "admin/overview"), 401).await;
    personal.session = format!("{}; {owner}", personal.session);
    let account = site.account(&personal.session).await;
    assert_eq!(uuid(&account["workspace_id"]), personal.space);
    assert_eq!(account["owner_session_active"], true);
    let overview = data(personal.read(site, "admin/overview")).await;
    let owner_csrf = overview["csrf_token"].as_str().unwrap();
    let issue_as = |session: &str| {
        new_key(site)
            .header(header::COOKIE, session)
            .header("x-relay-csrf", owner_csrf)
    };
    expect(issue_as(&owner), 401).await;
    let admin_change = || {
        site.post("admin/identity-links/options")
            .json(&json!({"action":"link","provider":"telegram"}))
    };
    expect(customer.mutation(admin_change()), 401).await;
    let logout = || {
        site.post("auth/admin/logout")
            .header(header::COOKIE, &personal.session)
    };
    expect(logout().header("x-relay-csrf", &personal.csrf), 403).await;
    expect(issue_as(&personal.session), 403).await;
    let key = personal.key(site).await;
    expect(site.get("admin/overview").bearer_auth(&key.bearer), 401).await;
    expect(admin_change().bearer_auth(&key.bearer), 401).await;
    expect(site.get("account").bearer_auth(&key.bearer), 401).await;
    expect(personal.read(site, "admin/pools/model-rules"), 200).await;
    check_api_pause(site, &personal, &key, owner_csrf).await;
    let signed_out = logout()
        .header("x-relay-csrf", owner_csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);
    let mut cleared_owner = false;
    for cookie in signed_out.headers().get_all(header::SET_COOKIE) {
        let value = cookie.to_str().unwrap();
        assert!(!value.starts_with(&format!("{SESSION}=")));
        cleared_owner |= value.starts_with("__Host-relay_admin=;") && value.contains("Max-Age=0");
    }
    assert!(cleared_owner);
    assert_eq!(
        signed_out.json::<Value>().await.unwrap()["data"]["signed_out"],
        true
    );

    // Send both original cookies again: losing owner access must not depend on the client clearing one.
    for path in ["admin/overview", "admin/pools/model-rules"] {
        expect(personal.read(site, path), 401).await;
    }
    expect(logout().header("x-relay-csrf", owner_csrf), 401).await;
    let account = site.account(&personal.session).await;
    assert_eq!(account["owner_session_active"], false);
    assert_eq!(uuid(&account["workspace_id"]), personal.space);
    personal.assert_only_key(site, &key).await;
    (personal, key)
}

async fn check_api_pause(site: &Site, customer: &Cabinet, key: &Key, owner_csrf: &str) {
    let set = |enabled| {
        site.client
            .patch(format!("{}{API}/admin/api-access", site.url))
            .header(header::ORIGIN, &site.url)
            .header(header::COOKIE, &customer.session)
            .header("x-relay-csrf", owner_csrf)
            .json(&json!({"enabled":enabled}))
    };
    let catalog = || {
        site.client
            .get(format!("{}/v1/models", site.url))
            .bearer_auth(&key.bearer)
    };
    expect(catalog(), 200).await;
    assert_eq!(data(set(false)).await["enabled"], false);
    expect(catalog(), 401).await;
    expect(
        site.client
            .post(format!("{}/v1/responses", site.url))
            .bearer_auth(&key.bearer)
            .json(&json!({"model":"fixture-text","input":"Test"})),
        401,
    )
    .await;
    expect(customer.mutation(new_key(site)), 409).await;
    assert_eq!(site.account(&customer.session).await["api_enabled"], false);
    customer.assert_only_key(site, key).await;
    assert_eq!(data(set(true)).await["enabled"], true);
    expect(catalog(), 200).await;
}

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn https_edge_keeps_cabinets_keys_receipts_and_dispatch_separate() {
    let port = caddy::reserve();
    let origin = caddy::origin(&port);
    let cluster = Cluster::new();
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let (mut state, customer_idp, customer_tokens, _, owner) =
        control_fixture(&cluster, &boot, &origin).await;
    let realm = state.customer.as_ref().unwrap().provider_id();
    let config = Config::parse(
        &include_str!("../../../config.example.toml").replace("http://localhost:1443", &origin),
    )
    .unwrap();
    let (admin, owner_idp, owner_tokens, owner_totp) =
        auth::linked_owner_fixture(&config, &boot, owner).await;
    state.auth = Some(admin);
    let control = http::router(state, None).unwrap();
    let control_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let text_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let supplier = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let supplier_url = format!("http://{}", supplier.local_addr().unwrap());
    let control_port = control_listener.local_addr().unwrap().port();
    let text_port = text_listener.local_addr().unwrap().port();
    text_store::install_roles(&cluster, &boot).await;
    let pay = db::connect(&config, &cluster.dsn("route_payment"))
        .await
        .unwrap();
    let worker = db::connect(&config, &cluster.dsn("route_worker"))
        .await
        .unwrap();
    let vault = text_store::vault(&cluster, &config, &origin).await;
    let text = inference::router(
        worker,
        &origin,
        vault.clone(),
        OutboundPolicy::default(),
        inference::WorkerOptions::default(),
    )
    .await
    .unwrap();
    let supplier_state = Arc::new(traffic::Supplier::default());
    tokio::select! {
        r = axum::serve(customer_idp, customer_tokens) => panic!("customer issuer stopped: {r:?}"),
        r = axum::serve(owner_idp, owner_tokens) => panic!("owner issuer stopped: {r:?}"),
        r = axum::serve(control_listener, control) => panic!("control stopped: {r:?}"),
        r = axum::serve(text_listener, text) => panic!("text worker stopped: {r:?}"),
        r = axum::serve(supplier, traffic::router(supplier_state.clone())) => panic!("supplier stopped: {r:?}"),
        _ = async {
            let edge = caddy::Edge::start(port, control_port, Some(text_port), None).await;
            println!("cabinet isolation: edge_pid={}", edge.pid());
            expect(edge.get("/v1/models"), 401).await;
            let site = Site { url: edge.origin.clone(), client: edge.http2.clone() };
            let people = [("google", "first"), ("telegram", "separate"), ("google", "owner-personal")];
            let mut candidates = Vec::new();
            for (method, subject) in people {
                let r = site.sign_in(method, subject).await;
                candidates.push(location(&r).strip_prefix("/login#review=").unwrap().parse().unwrap());
            }
            let scope = approve_testers(&boot, owner, realm, &candidates).await;
            let a = Cabinet::login(&site, people[0].0, people[0].1).await;
            let b = Cabinet::login(&site, people[1].0, people[1].1).await;
            let personal = Cabinet::login(&site, people[2].0, people[2].1).await;
            assert!(a.space != b.space && a.space != personal.space && b.space != personal.space);
            let (personal, owner_key) = owner_cabinet(&site, personal, &a, &owner_totp).await;
            traffic::publish(&boot, scope, &vault, &supplier_url).await;
            traffic::fund(&boot, &pay, a.space, b.space).await;
            traffic::check(&site, &boot, &supplier_state, &a, &b, &personal, &owner_key).await;
            let log = std::fs::read_to_string(&edge.log).unwrap();
            assert!(!log.contains(&owner_key.bearer));
            for pair in personal.session.split("; ").chain([a.session.as_str(), b.session.as_str()]) {
                assert!(!log.contains(pair.split_once('=').unwrap().1));
            }
        } => (),
    }
}
