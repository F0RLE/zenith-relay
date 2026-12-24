use super::*;
use crate::{
    config::Config,
    test_cluster as cluster,
    vault::{ImportRoute, Purpose, SourceReadError},
};
use std::fs;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn outbound_observation_requires_the_same_pin_after_worker_restart() {
    const BASE: &str = include_str!("../../config.example.toml");
    const ENDPOINT: &str = "https://fixture.example/v1";
    // Only config and database data: no external IP is contacted.
    const PIN: &str = "1.1.1.1";
    const CHANGED: &str = "1.0.0.1";
    let c = cluster::Cluster::new();
    let source = Uuid::new_v4();
    let config_for_pin = |pin| {
        let base = BASE
            .replace("http://localhost:1443", "https://relay.example")
            .replace(
                "admin_rp_id = \"localhost\"",
                "admin_rp_id = \"relay.example\"",
            );
        Config::parse(&format!(
            "{base}\n[[network.outbound_policy.text_sources]]\nsource = '{source}'\nendpoint = '{ENDPOINT}'\nipv4 = '{pin}'\n"
        ))
        .unwrap()
    };
    let config = config_for_pin(PIN);
    let origin = &config.server.public_origin;
    let admin = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    db::migrate(&admin, origin).await.unwrap();
    c.create_logins(&admin, &["test_vault", "test_qualifier", "test_inference"])
        .await;
    for (sql, var, role) in [
        (
            include_str!("../../vault-grants.sql"),
            ":\"vault_role\"",
            "test_vault",
        ),
        (
            include_str!("../../qualification-grants.sql"),
            ":\"qualification_role\"",
            "test_qualifier",
        ),
        (
            include_str!("../../inference-grants.sql"),
            ":\"inference_role\"",
            "test_inference",
        ),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace(var, role)))
            .execute(&admin)
            .await
            .unwrap();
    }
    let scope = Uuid::new_v4();
    sqlx::query(
        "WITH actor AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
         owner AS (INSERT INTO relay_hosted.admin_assignments(user_id,role) SELECT id,'owner' FROM actor RETURNING user_id),
         issuer AS (INSERT INTO relay_hosted.identity_providers VALUES (gen_random_uuid(),'https://identity.example','fixture',$1) RETURNING id),
         scoped AS (INSERT INTO relay_hosted.configuration_revisions
            SELECT $2,2,1,'qualification','verify_customer_access',owner.user_id,issuer.id,ARRAY[gen_random_uuid()],
                now(),now()+interval '1 hour' FROM owner,issuer RETURNING id)
         UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=(SELECT id FROM scoped)",
    )
    .bind(&[42u8; 32][..])
    .bind(scope)
    .execute(&admin)
    .await
    .unwrap();
    let root = c.temp.path().join("vault");
    let key = c.temp.path().join("vault-key");
    fs::create_dir(&root).unwrap();
    fs::write(&key, [91; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let vp = db::connect(&config, &c.dsn("test_vault")).await.unwrap();
    let vault = Vault::open(&vp, origin, &root, &key).await.unwrap();
    vault
        .put(source, Purpose::Provider, 0, b"fixture-key")
        .await
        .unwrap();
    check_proxy_snapshot(&admin, &vault).await;
    let qp = db::connect(&config, &c.dsn("test_qualifier"))
        .await
        .unwrap();
    assert!(crate::qualification::check_watch(&qp, origin).await.is_ok());
    assert_eq!(
        crate::qualification::scope(&qp, origin).await.unwrap().id(),
        scope
    );
    check_proxied_evidence(&qp, &vault, origin, scope).await;
    let item = Uuid::new_v4();
    let profile = json!({
        "id":item,"scope":scope,"source":source,"source_label":"Fixture","endpoint":ENDPOINT,
        "model":"fixture-text","provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "max_input_bytes":4000,"max_output_tokens":64,"tokens_per_byte":1,"overhead_tokens":0,
        "close_after_s":65,"valid_for_s":3600,"direct_ipv4":PIN
    });
    let step = |profile: &Value, action| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.text_check_step($1,$2,$3,$4,1,0,false,$5,$6)",
        )
        .bind(origin)
        .bind(scope)
        .bind(item)
        .bind(source)
        .bind(sqlx::types::Json(profile.clone()))
        .bind(action)
    };
    assert_eq!(
        step(&profile, "prepare").fetch_one(&qp).await.unwrap(),
        "prepared"
    );
    let mut different = profile.clone();
    different["direct_ipv4"] = json!(CHANGED);
    assert_eq!(
        step(&different, "claim").fetch_one(&qp).await.unwrap(),
        "conflict"
    );
    assert_eq!(
        step(&profile, "claim").fetch_one(&qp).await.unwrap(),
        "claimed"
    );
    let record = |ip: Option<&'static str>| {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.record_text_check($1,$2,$3,$4,1,0,false,$5,'fixture-text','Fixture',4000,64,1,0,65,3600,$6::text::inet)")
            .bind(origin).bind(scope).bind(item).bind(source).bind(ENDPOINT).bind(ip)
    };
    assert!(!record(None).fetch_one(&qp).await.unwrap());
    assert!(!record(Some(CHANGED)).fetch_one(&qp).await.unwrap());
    assert!(record(Some(PIN)).fetch_one(&qp).await.unwrap());
    assert_eq!(
        step(&profile, "prepare").fetch_one(&qp).await.unwrap(),
        "done"
    );
    let offer = Uuid::new_v4();
    sqlx::query(
        "WITH purchase AS (
          INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
          VALUES($2,1,1,0,1) RETURNING revision
         ), published AS (
          INSERT INTO relay_hosted.text_offers (id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
              max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
          SELECT $1,id,scope_id,source_id,provider_revision,base_url,model,1,max_input_bytes,max_output_tokens,
              tokens_per_byte,overhead_tokens,1,0,1,close_after_s FROM relay_hosted.text_inventory WHERE id=$2 RETURNING id)
         UPDATE relay_hosted.text_model_rules SET admitted=true,enabled=true,first_live_revision=1,
             last_offer=(SELECT id FROM published),purchase_revision=(SELECT revision FROM purchase) WHERE id=$2",
    )
    .bind(offer)
    .bind(item)
    .execute(&admin)
    .await
    .unwrap();

    qp.close().await;
    vp.close().await;
    admin.close().await;
    c.stop();
    c.start();
    let vp = db::connect(&config, &c.dsn("test_vault")).await.unwrap();
    let vault = Vault::open(&vp, origin, &root, &key).await.unwrap();
    let wp = db::connect(&config, &c.dsn("test_inference"))
        .await
        .unwrap();
    let app = router(
        wp.clone(),
        origin,
        vault.clone(),
        config.network.outbound_policy.clone(),
        WorkerOptions::default(),
    )
    .await
    .unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listener = socket.local_addr().unwrap();
    let service = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (path, status) in [
        ("/health/ready", 200),
        ("/v1/models", 401),
        ("/v1/images/models", 404),
    ] {
        let reply = client
            .get(format!("http://{listener}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), status, "{path}");
    }
    service.abort();
    let capacity = super::admission::Capacity::default();
    let worker = |outbound_policy| Ingress {
        account_link: None,
        workers: super::workers::Workers::new(Default::default()).unwrap(),
        store: Arc::new(Store::new(
            Arc::new(super::WorkerDatabase::new(wp.clone())),
            origin.clone(),
            hmac::Key::new(hmac::HMAC_SHA256, &[27; 32]),
            None,
            &capacity,
            None,
        )),
        vault: vault.clone(),
        outbound_policy,
        transports: Default::default(),
        selection: Selection::default(),
        reads: ReadBudget::new(&wp, 0),
        capacity: capacity.clone(),
        sockets: None,
        drain: Default::default(),
    };
    let admin = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    let mut config: Value = sqlx::query_scalar("SELECT relay_hosted.text_offer_config($1,$2)")
        .bind(offer)
        .bind(origin)
        .fetch_one(&admin)
        .await
        .unwrap();
    config["cost"] = json!(8);
    config["rate_revision"] = json!(1);
    config["busy"] = json!(false);
    config["priority"] = json!(0);
    let approved: store::Route = serde_json::from_value(config).unwrap();
    let initial = worker(config_for_pin(PIN).network.outbound_policy);
    routing::runtime(&initial, &approved, WireApi::Responses, None)
        .await
        .unwrap();
    routing::runtime(&initial, &approved, WireApi::Responses, None)
        .await
        .unwrap();
    assert_eq!(initial.transports.lock().unwrap().len(), 1);
    assert_eq!(approved.supplier.direct_ipv4.unwrap().to_string(), PIN);
    assert_eq!(
        routing::runtime(&initial, &approved, WireApi::Gemini, None)
            .await
            .err(),
        Some("qualified source protocol differs from request")
    );
    drop(initial);
    let changed = worker(config_for_pin(CHANGED).network.outbound_policy);
    assert_eq!(
        routing::runtime(&changed, &approved, WireApi::Responses, None)
            .await
            .err(),
        Some("outbound approval changed since qualification")
    );
    let removed = worker(OutboundPolicy::default());
    assert_eq!(
        routing::runtime(&removed, &approved, WireApi::Responses, None)
            .await
            .err(),
        Some("text source has no outbound approval")
    );
}

// Exercise the actual qualifier grants and vault binding without opening a socket.
async fn check_proxied_evidence(pool: &PgPool, vault: &Vault, origin: &str, scope: Uuid) {
    const ENDPOINT: &str = "https://supplier.example/v1";
    const DIRECT: &str = "1.1.1.1";
    const PROXY: &str = "1.0.0.1";
    let source = Uuid::new_v4();
    let item = Uuid::new_v4();
    vault
        .put(source, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    vault
        .put(source, Purpose::Proxy, 0, b"https://proxy.example:8443/")
        .await
        .unwrap();
    let alias = Uuid::new_v4();
    vault
        .put(alias, Purpose::Provider, 0, b"fixture-alias")
        .await
        .unwrap();
    vault
        .put(alias, Purpose::Proxy, 0, b"https://PROXY.example:8443")
        .await
        .unwrap();
    let binding = async |id| {
        vault
            .read_source(id, ENDPOINT, 1, Some(1))
            .await
            .unwrap()
            .proxy_tag
            .unwrap()
    };
    assert!(binding(source).await == binding(alias).await);
    vault
        .put(alias, Purpose::Proxy, 1, b"https://other.example:8443")
        .await
        .unwrap();
    assert_eq!(
        vault.read_source(alias, ENDPOINT, 1, Some(1)).await.err(),
        Some(SourceReadError::Proxy)
    );
    let replacement = vault
        .read_source(alias, ENDPOINT, 1, Some(2))
        .await
        .unwrap();
    assert!(binding(source).await != replacement.proxy_tag.unwrap());
    let profile = json!({
        "id":item,"scope":scope,"source":source,"source_label":"Proxied","endpoint":ENDPOINT,
        "model":"fixture-text","provider_revision":1,"proxy_revision":1,"uses_proxy":true,
        "max_input_bytes":4000,"max_output_tokens":64,"tokens_per_byte":1,"overhead_tokens":0,
        "close_after_s":65,"valid_for_s":3600,"direct_ipv4":DIRECT,"proxy_ipv4":PROXY
    });
    for (action, expected) in [("prepare", "prepared"), ("claim", "claimed")] {
        let step: String =
            sqlx::query_scalar("SELECT relay_hosted.text_check_step($1,$2,$3,$4,1,1,true,$5,$6)")
                .bind(origin)
                .bind(scope)
                .bind(item)
                .bind(source)
                .bind(&profile)
                .bind(action)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(step, expected);
    }
    for (direct, proxy, accepted) in [
        (PROXY, PROXY, false),
        (DIRECT, DIRECT, false),
        (DIRECT, PROXY, true),
    ] {
        let recorded: bool = sqlx::query_scalar(
            "SELECT relay_hosted.record_text_check($1,$2,$3,$4,1,1,true,$5,'fixture-text',
                'Proxied',4000,64,1,0,65,3600,$6::text::inet,$7::text::inet)",
        )
        .bind(origin)
        .bind(scope)
        .bind(item)
        .bind(source)
        .bind(ENDPOINT)
        .bind(direct)
        .bind(proxy)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(recorded, accepted);
    }
    for (pin, allowed) in [(DIRECT, false), (PROXY, true)] {
        let policy: OutboundPolicy = serde_json::from_value(json!({"text_sources":[{
            "source":source,"endpoint":ENDPOINT,"ipv4":DIRECT,
            "proxy":{"host":"proxy.example","port":8443,"ipv4":pin,"revision":1}
        }]}))
        .unwrap();
        let policy = policy.for_origin(origin).unwrap();
        let route = SourceRoute::verify(
            &policy,
            source,
            ENDPOINT,
            SourceRevisions::new(1, Some(1)),
            Some(DIRECT.parse().unwrap()),
        )
        .unwrap();
        let (_, transport) = route.load(vault, None).await.unwrap();
        let lease = transport.auxiliary(pool, origin, Some(item), None).await;
        assert_eq!(matches!(lease, Ok(Some(_))), allowed);
    }
}

async fn check_proxy_snapshot(admin: &PgPool, vault: &Vault) {
    use SourceReadError::{Provider, Proxy, SavedRoute};

    const ENDPOINT: &str = "http://127.0.0.1:19081/v1";
    const OTHER_ENDPOINT: &str = "http://127.0.0.1:19082/v1";
    const KEY: &[u8] = b"synthetic-key";
    const ROUTE: &[u8] = b"http://test:synthetic@127.0.0.1:19080/";
    let id = Uuid::new_v4();
    let operation = Uuid::new_v4();
    // A missing slot is not an endpoint mismatch. Neither a proxy-only
    // source nor a revoked slot at the expected revision can be used.
    let missing = Uuid::new_v4();
    assert_eq!(
        vault.read_source(missing, ENDPOINT, 1, None).await.err(),
        Some(Provider)
    );
    vault.put(missing, Purpose::Proxy, 0, ROUTE).await.unwrap();
    assert_eq!(
        vault.read_source(missing, ENDPOINT, 1, Some(1)).await.err(),
        Some(Provider)
    );
    vault
        .provision_api(operation, id, KEY, ImportRoute::Proxy(ROUTE))
        .await
        .unwrap();

    let mut writer = admin.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM (SELECT pg_advisory_xact_lock(98653249,1)) locked",
    )
    .fetch_one(&mut *writer)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relay_hosted.web_source_intakes
            (installation_id,operation_id,source_id,actor,label,endpoint,models,proxied,expires_at,committed_at)
         SELECT i.id,$1,$2,a.user_id,'Proxy fixture',$3,ARRAY['fixture-text'],true,now()+interval '1 minute',now()
         FROM relay_hosted.installations i CROSS JOIN relay_hosted.admin_assignments a WHERE a.role='owner'",
    )
    .bind(operation)
    .bind(id)
    .bind(ENDPOINT)
    .execute(&mut *writer)
    .await
    .unwrap();

    let load =
        |endpoint: &'static str, provider, proxy| vault.read_source(id, endpoint, provider, proxy);
    let (result, ()) = tokio::join!(load(OTHER_ENDPOINT, 1, Some(1)), async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(blocker)
                .fetch_one(admin)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("source read waits for the vault writer");
        writer.commit().await.unwrap();
    });
    assert_eq!(result.err(), Some(SavedRoute));
    assert_eq!(load(ENDPOINT, 1, None).await.err(), Some(SavedRoute));
    assert_eq!(load(ENDPOINT, 2, Some(1)).await.err(), Some(Provider));
    assert_eq!(load(ENDPOINT, 1, Some(2)).await.err(), Some(Proxy));
    let secrets = load(ENDPOINT, 1, Some(1)).await.unwrap();
    assert_eq!(secrets.provider.as_slice(), KEY);
    assert_eq!(secrets.proxy.unwrap().as_slice(), ROUTE);
    vault.revoke(id, Purpose::Proxy, 1).await.unwrap();
    assert_eq!(load(ENDPOINT, 1, Some(1)).await.err(), Some(Proxy));
    assert_eq!(load(ENDPOINT, 1, Some(2)).await.err(), Some(Proxy));
    assert_eq!(
        load(OTHER_ENDPOINT, 1, Some(2)).await.err(),
        Some(SavedRoute)
    );
    vault.revoke(id, Purpose::Provider, 1).await.unwrap();
    assert_eq!(load(ENDPOINT, 2, Some(2)).await.err(), Some(Provider));
}
