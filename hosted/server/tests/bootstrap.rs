#[path = "support/owner.rs"]
mod owner;
#[allow(dead_code)]
#[path = "support/partial_text.rs"]
mod partial_text;
#[path = "support/prerelease_migrations.rs"]
mod prerelease;
#[path = "support/purchase_budget_upgrade.rs"]
mod purchase_budget_upgrade;
mod support;
#[path = "support/vault.rs"]
mod vault;

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use sqlx::{PgPool, migrate::Migrate};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use support::{Cluster, Process};
use uuid::Uuid;
use zenith_relay_hosted::{config::Config, db};

const MIGRATOR: &str = "fixture_migrator";
const RUNTIME: &str = "fixture_runtime";
const SETUP: &str = "fixture_setup";

#[tokio::test]
#[ignore = "creates a private temporary cluster; set RELAY_TEST_PG_BIN to the PostgreSQL bin directory"]
async fn empty_install_restart_and_fail_closed() {
    let c = Cluster::new();
    let bootstrap = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    let rates: Value = serde_json::from_str(include_str!("fixtures/retail-rates.json")).unwrap();
    for row in rates["valid"].as_array().unwrap() {
        let (wire, charge): (String, String) = sqlx::query_as(
            "SELECT ($1::text::numeric(30,12))::text, ceil($1::text::numeric * $2::bigint)::text",
        )
        .bind(row["input"].as_str().unwrap())
        .bind(row["tokens"].as_str().unwrap().parse::<i64>().unwrap())
        .fetch_one(&bootstrap)
        .await
        .unwrap();
        assert_eq!(wire, row["wire"].as_str().unwrap());
        assert_eq!(
            charge.parse::<i64>().ok(),
            row["micro_usd"].as_str().map(|s| s.parse().unwrap())
        );
    }
    c.create_logins(&bootstrap, &[MIGRATOR, RUNTIME, SETUP, "fixture_vault"])
        .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&bootstrap)
        .await
        .unwrap();
    let port = support::port();
    let origin = format!("http://localhost:{port}");
    let url = format!("{origin}/api/hosted/v1/public/config");
    let cfg = c.temp.path().join("server.toml");
    let bundle = support::bundle();
    let server_file = |name: &str, fallback: &str| {
        bundle.as_ref().map_or_else(
            || fallback.to_owned(),
            |dir| fs::read_to_string(dir.join("server").join(name)).unwrap(),
        )
    };
    let toml = server_file(
        "config.example.toml",
        include_str!("../config.example.toml"),
    )
    .replace("1443", &port.to_string())
    .replace("name = \"Relay Hosted\"", "name = \"Fixture Site\"")
    .replace("# logo = \"logo.svg\"", "logo = \"logo.svg\"")
    .replace("# terms =", "terms =");
    fs::write(&cfg, &toml).unwrap();
    let config = Config::parse(&toml).unwrap();
    let runtime = db::connect(&config, &c.dsn(RUNTIME)).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    assert_eq!(
        db::upgrade_plan(&runtime, &origin).await,
        Err("cannot read installation migration history")
    );
    assert!(
        !c.cli(RUNTIME, &cfg)
            .arg("migrate")
            .output()
            .unwrap()
            .status
            .success()
    );
    let migrate = || c.cli(MIGRATOR, &cfg).arg("migrate").spawn().unwrap();
    let previous_id = verify_prerelease_history(&c, &bootstrap, &config, &cfg, &origin).await;
    let mut gate = bootstrap.acquire().await.unwrap();
    gate.close_on_drop();
    gate.lock().await.unwrap();
    let (mut a, mut b) = (Process(migrate()), Process(migrate()));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND NOT granted
                 AND database=(SELECT oid FROM pg_database WHERE datname=current_database())",
            )
            .fetch_one(&bootstrap)
            .await
            .unwrap();
            if waiting == 2 {
                break;
            }
            assert!(a.0.try_wait().unwrap().is_none() && b.0.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both installers reached the migration lock");
    tokio::time::sleep(Duration::from_millis(config.database.lock_timeout_ms + 200)).await;
    assert!(a.0.try_wait().unwrap().is_none() && b.0.try_wait().unwrap().is_none());
    gate.unlock().await.unwrap();
    drop(gate);
    assert!(a.0.wait().unwrap().success() && b.0.wait().unwrap().success());
    let identity = || {
        sqlx::query_as::<_, (String, String, i64)>(
            "SELECT i.id::text, s.mode, s.admission_epoch FROM relay_hosted.installations i
         JOIN relay_hosted.service_control s ON s.installation_id=i.id",
        )
        .fetch_all(&bootstrap)
    };
    let original = identity().await.unwrap();
    assert_eq!(original.len(), 1);
    assert_ne!(original[0].0, previous_id);
    assert!(Uuid::parse_str(&original[0].0).is_ok());
    assert_eq!((&*original[0].1, original[0].2), ("setup", 1));
    let target = verify_upgrade_plan(&bootstrap, &origin).await;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime, fixture_setup;
         GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO fixture_runtime, fixture_setup;
         GRANT SELECT ON relay_hosted.pending_owner TO fixture_setup;
         GRANT EXECUTE ON FUNCTION relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint) TO fixture_setup;",
    ).execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&bootstrap, &origin).await.is_err());
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        server_file("runtime-grants.sql", include_str!("../runtime-grants.sql"))
            .replace(":\"runtime_role\"", RUNTIME),
    ))
    .execute(&bootstrap)
    .await
    .unwrap();
    let upgrade_check = || {
        c.cli(RUNTIME, &cfg)
            .args(["upgrade-check", "--exact"])
            .output()
            .unwrap()
    };
    let checked = upgrade_check();
    assert!(checked.status.success());
    let versions = format!("Installed schema: {target}. Target schema: {target}.");
    assert_eq!(
        String::from_utf8(checked.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [versions.as_str(), "No pending migrations."]
    );
    assert!(
        sqlx::query("SELECT generation FROM relay_hosted.connection_secret_slots")
            .execute(&runtime)
            .await
            .is_err()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT has_function_privilege('fixture_setup','relay_hosted.owner_connections(text,bytea,uuid)','EXECUTE')
                 OR has_function_privilege('fixture_setup','relay_hosted.owner_connections(text,bytea,uuid,text)','EXECUTE')
                 OR has_function_privilege('fixture_runtime','relay_hosted.connection_page(uuid,uuid,text)','EXECUTE')",
        )
        .fetch_one(&bootstrap)
        .await
        .unwrap()
    );
    sqlx::query("GRANT SELECT (passkey) ON relay_hosted.admin_credentials TO fixture_runtime")
        .execute(&bootstrap)
        .await
        .unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query("REVOKE SELECT (passkey) ON relay_hosted.admin_credentials FROM fixture_runtime")
        .execute(&bootstrap)
        .await
        .unwrap();
    sqlx::query("GRANT EXECUTE ON FUNCTION relay_hosted.post_verified_payment(uuid,text,text,text,bigint) TO fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query("REVOKE EXECUTE ON FUNCTION relay_hosted.post_verified_payment(uuid,text,text,text,bigint) FROM fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_ok());
    sqlx::query(
        "GRANT EXECUTE ON FUNCTION relay_hosted.claim_payment_refund(uuid) TO fixture_runtime",
    )
    .execute(&bootstrap)
    .await
    .unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query(
        "REVOKE EXECUTE ON FUNCTION relay_hosted.claim_payment_refund(uuid) FROM fixture_runtime",
    )
    .execute(&bootstrap)
    .await
    .unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_ok());
    sqlx::query("REVOKE EXECUTE ON FUNCTION relay_hosted.customer_wallet(text,uuid,bytea,bytea) FROM fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query("GRANT EXECUTE ON FUNCTION relay_hosted.customer_wallet(text,uuid,bytea,bytea) TO fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_ok());
    sqlx::query("REVOKE EXECUTE ON FUNCTION relay_hosted.owner_text_price_inputs(text,bytea,uuid,boolean) FROM fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query("GRANT EXECUTE ON FUNCTION relay_hosted.owner_text_price_inputs(text,bytea,uuid,boolean) TO fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    sqlx::query("GRANT EXECUTE ON FUNCTION relay_hosted.text_price_inputs(relay_hosted.text_inventory,boolean) TO fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    sqlx::query("REVOKE EXECUTE ON FUNCTION relay_hosted.text_price_inputs(relay_hosted.text_inventory,boolean) FROM fixture_runtime")
        .execute(&bootstrap).await.unwrap();
    assert!(db::check_runtime(&runtime, &origin).await.is_ok());
    assert!(
        db::check_runtime(&runtime, "https://another.example")
            .await
            .is_err()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.bind_first_owner(id, authorization_epoch, public_origin,
            gen_random_uuid(), 'fixture', '{}', 0) FROM relay_hosted.pending_owner",
        )
        .fetch_one(&bootstrap)
        .await
        .unwrap()
    );
    assert!(
        sqlx::query("UPDATE relay_hosted.service_control SET revision=2")
            .execute(&runtime)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("SELECT * FROM relay_hosted.installations")
            .execute(&runtime)
            .await
            .is_err()
    );

    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = match &bundle {
        Some(dir) if dir.join("web").is_dir() => Some(dir.join("web")),
        Some(_) => None,
        None => match std::env::var_os("RELAY_HOSTED_TEST_WEB") {
            Some(value) if value == "1" => Some(web.join("dist")),
            Some(path) if Path::new(&path).is_absolute() => Some(path.into()),
            _ => None,
        },
    };
    let serve = || {
        let mut cmd = c.cli(RUNTIME, &cfg);
        cmd.arg("serve");
        if let Some(dist) = &dist {
            cmd.arg("--web-dist").arg(dist);
        }
        Process(cmd.spawn().unwrap())
    };
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let probe = |path: &str, expected: StatusCode| {
        let request = http.get(format!("{origin}/health/{path}"));
        async move {
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), expected, "{}", response.url());
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert!(response.bytes().await.unwrap().is_empty());
        }
    };
    let noauth = c.temp.path().join("noauth.toml");
    let other_port = support::port();
    fs::write(
        &noauth,
        toml.replace(
            &format!("bind = \"127.0.0.1:{port}\""),
            &format!("bind = \"127.0.0.1:{other_port}\""),
        )
        .lines()
        .filter(|l| {
            !["[auth]", "admin_rp_id", "[branding]", "name =", "logo ="]
                .iter()
                .any(|prefix| l.starts_with(prefix))
        })
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();
    let mut noauth_server = Process(c.cli(RUNTIME, &noauth).arg("serve").spawn().unwrap());
    let alt = format!("http://localhost:{other_port}/api/hosted/v1/");
    support::ready(&mut noauth_server, &http, &format!("{alt}public/config")).await;
    let public = http
        .get(format!("{alt}public/config"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(public["data"]["display_name"], "Relay Hosted");
    assert!(public["data"].get("logo_url").is_none());
    assert_eq!(
        http.get(format!("{alt}public/logo"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http.post(format!("{alt}auth/admin/sign-in/options"))
            .header("origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    drop(noauth_server);
    let branding = c.temp.path().join("branding");
    fs::create_dir(&branding).unwrap();
    fs::write(
        branding.join("logo.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 2"><rect width="4" height="2" fill="#307040"/></svg>"##,
    )
    .unwrap();
    let mut server = serve();
    support::ready(&mut server, &http, &url).await;
    probe("live", StatusCode::OK).await;
    probe("ready", StatusCode::OK).await;
    vault::verify(&c, &cfg, &config, &origin, &bootstrap, &runtime).await;
    let logo_url = check_public_logo(&http, &origin, &url).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let r = http
            .get(&url)
            .header("x-request-id", "caller")
            .header("x-forwarded-host", "foreign.example")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()["cache-control"], "no-store");
        assert!(!r.headers().contains_key("set-cookie"));
        let v = r.json::<Value>().await.unwrap();
        let id = Uuid::parse_str(v["meta"]["request_id"].as_str().unwrap()).unwrap();
        ids.push(id);
        assert_eq!(
            v,
            json!({"data":{"display_name":"Fixture Site","logo_url":logo_url,"login_methods":[],"studio_enabled":false,"registration_open":false,
            "policy_links":{"terms":"https://docs.example.org/terms"}},
            "meta":{"api_version":"1","request_id":id}})
        );
    }
    assert_ne!(ids[0], ids[1]);
    for headers in [
        ("cookie", "__Host-relay_customer=fixture"),
        ("authorization", "Bearer fixture"),
    ] {
        assert_eq!(
            http.get(format!("{origin}/api/hosted/v1/admin/overview"))
                .header(headers.0, headers.1)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let options = format!("{origin}/api/hosted/v1/auth/admin/sign-in/options");
    assert_eq!(http.post(&options).send().await.unwrap().status(), 403);
    let r = http
        .post(&options)
        .header("origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v = r.json::<Value>().await.unwrap();
    assert_eq!(v["data"]["publicKey"]["userVerification"], "required");
    assert_eq!(v["data"]["publicKey"]["allowCredentials"], json!([]));
    let endpoints = [
        ("/api/hosted/v1/setup/start", 404),
        ("/api/hosted/v1/admin/setup", 404),
        ("/api/hosted/v1/customer/keys", 404),
        ("/api/hosted/v1/payments", 401),
        ("/api/hosted/v1/payments/webhooks/fixture", 404),
        ("/v1/responses", 404),
        ("/health/ready", 405),
        ("/api/hosted/v1/public/config", 405),
    ];
    for (path, status) in endpoints {
        let r = http.post(format!("{origin}{path}")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), status);
        assert_eq!(
            r.json::<Value>().await.unwrap()["error"]["retryable"],
            false
        );
    }
    drop(server);
    assert!(migrate().wait().unwrap().success());
    let mut server = serve();
    support::ready(&mut server, &http, &url).await;
    assert_eq!(identity().await.unwrap(), original);
    if let Some(dist) = &dist {
        assert!(
            Command::new("bun")
                .current_dir(&web)
                .args(["tests/production-entry.mjs", &origin])
                .status()
                .expect("production browser test")
                .success()
        );
        drop(server);
        owner::verify(&c, &cfg, &origin, &bootstrap, &http, &serve, dist).await;
        assert!(migrate().wait().unwrap().success());
        server = serve();
        support::ready(&mut server, &http, &url).await;
        assert_eq!(identity().await.unwrap(), original);
        assert_eq!(
            http.post(format!("{origin}/api/hosted/v1/setup/start"))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    } else {
        assert_eq!(
            http.get(&origin).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    // Simulate a newer schema while this older web/server pair is running.
    sqlx::query("INSERT INTO relay_hosted._sqlx_migrations (version, description, success, checksum, execution_time) VALUES (9999, 'fixture', true, '', 0)")
        .execute(&bootstrap).await.unwrap();
    let unavailable = || http.get(&url).send();
    let r = unavailable().await.unwrap();
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    probe("live", StatusCode::OK).await;
    probe("ready", StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(
        http.post(&options)
            .header("origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    assert_eq!(
        r.json::<Value>().await.unwrap()["error"]["code"],
        "unavailable"
    );
    assert!(db::check_runtime(&runtime, &origin).await.is_err());
    let older = upgrade_check();
    assert!(!older.status.success());
    assert!(older.stdout.is_empty());
    assert_eq!(
        String::from_utf8(older.stderr).unwrap().trim(),
        "relay-hosted: database schema is newer than this binary"
    );
    drop(server);
    assert!(
        !c.cli(RUNTIME, &cfg)
            .arg("serve")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!migrate().wait().unwrap().success());
    sqlx::query("DELETE FROM relay_hosted._sqlx_migrations WHERE version=9999")
        .execute(&bootstrap)
        .await
        .unwrap();
    let mut server = serve();
    support::ready(&mut server, &http, &url).await;
    // Seed a database session so the lock regression runs without a browser.
    let claimed: Option<bool> = sqlx::query_scalar(
        "SELECT relay_hosted.bind_first_owner(id, authorization_epoch, public_origin,
            gen_random_uuid(), '\\x01'::bytea, '{}',
            floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint + 60000)
         FROM relay_hosted.pending_owner",
    )
    .fetch_optional(&bootstrap)
    .await
    .unwrap();
    assert_ne!(claimed, Some(false));
    let verifier = &[42_u8; 32];
    let sessions = sqlx::query(
        "INSERT INTO relay_hosted.admin_sessions SELECT $1,user_id,credential_id,installation_epoch,
            user_epoch,now(),now(),now()+interval '8 hours' FROM relay_hosted.active_owner_credentials LIMIT 1",
    )
    .bind(verifier.as_slice())
    .execute(&bootstrap)
    .await
    .unwrap();
    assert_eq!(sessions.rows_affected(), 1);
    let mut duplicate = Process(
        c.cli(RUNTIME, &noauth)
            .arg("serve")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert!(!support::exited(&mut duplicate).await.success());
    let reason = std::io::read_to_string(duplicate.0.stderr.take().unwrap()).unwrap();
    assert_eq!(
        reason.trim(),
        "relay-hosted: serve already runs for this installation"
    );
    let preserved: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM relay_hosted.admin_sessions WHERE verifier=$1)",
    )
    .bind(verifier.as_slice())
    .fetch_one(&bootstrap)
    .await
    .unwrap();
    assert!(preserved);

    // Control must not keep serving with an expired single-process lock.
    runtime.close().await;
    bootstrap.close().await;
    c.stop();
    assert!(!support::exited(&mut server).await.success());
    c.start();
    let mut server = serve();
    support::ready(&mut server, &http, &format!("{origin}/health/ready")).await;
    drop(server);
    verify_control_slots(&c, &cfg, &origin, &http).await;
}

async fn check_public_logo(http: &Client, origin: &str, config_url: &str) -> String {
    let config: Value = http
        .get(config_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let path = config["data"]["logo_url"].as_str().unwrap();
    let url = format!("{origin}{path}");
    let response = http.get(&url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("set-cookie"));
    let data = response.bytes().await.unwrap();
    let hash = ring::digest::digest(&ring::digest::SHA256, &data);
    assert_eq!(
        path,
        format!(
            "/api/hosted/v1/public/logo?v={}",
            hex::encode(hash.as_ref())
        )
    );
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data))
        .read_info()
        .unwrap();
    let mut decoded = vec![0; decoder.output_buffer_size().unwrap()];
    let frame = decoder.next_frame(&mut decoded).unwrap();
    assert_eq!((frame.width, frame.height), (512, 256));
    assert_eq!(&decoded[..4], &[0x30, 0x70, 0x40, 255]);
    let head = http.head(&url).send().await.unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-type"], "image/png");
    assert!(head.bytes().await.unwrap().is_empty());
    path.to_owned()
}

async fn verify_control_slots(c: &Cluster, cfg: &Path, origin: &str, http: &Client) {
    use ring::{hkdf, hmac};
    let root = c.temp.path();
    let site = root.join("slot-site");
    fs::create_dir_all(site.join("assets")).unwrap();
    fs::write(site.join("index.html"), "fixture site").unwrap();
    fs::write(
        root.join("active.caddy"),
        "# relay-rollout-v1 blue fixture -\n",
    )
    .unwrap();
    let secret = c.role_file("browser-key");
    fs::write(&secret, [11; 32]).unwrap();
    let cookie = [23; 32];
    let key = hkdf::Salt::new(hkdf::HKDF_SHA256, origin.as_bytes()).extract(&[11; 32]);
    let owner = hmac::Key::from(
        key.expand(&[b"relay-hosted:owner-browser:v1"], hmac::HMAC_SHA256)
            .unwrap(),
    );
    let mut tag = hmac::Context::with_key(&owner);
    tag.update(b"session-v1");
    tag.update(&cookie);
    let boot = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    let written = sqlx::query(
        "INSERT INTO relay_hosted.admin_sessions
         SELECT $1,user_id,credential_id,installation_epoch,user_epoch,now(),now(),now()+interval '1 hour'
         FROM relay_hosted.active_owner_credentials LIMIT 1",
    )
    .bind(tag.sign().as_ref())
    .execute(&boot)
    .await
    .unwrap();
    assert_eq!(written.rows_affected(), 1);
    let cookie = format!("__Host-relay_admin={}", hex::encode(cookie));
    let spawn = |slot, port| {
        Process(
            c.cli(RUNTIME, cfg)
                .env("ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE", &secret)
                .env("ZENITH_RELAY_HOSTED_ROUTES_DIR", root)
                .env("ZENITH_RELAY_HOSTED_SLOT", slot)
                .args([
                    "serve-slot",
                    "--bind",
                    &format!("127.0.0.1:{port}"),
                    "--web-dist",
                ])
                .arg(&site)
                .spawn()
                .unwrap(),
        )
    };
    let mut slots = vec![];
    let mut before = None;
    for slot in ["blue", "green"] {
        let port = support::port();
        let url = format!("http://127.0.0.1:{port}");
        let mut process = spawn(slot, port);
        support::ready(&mut process, http, &format!("{url}/health/ready")).await;
        let overview = format!("{url}/api/hosted/v1/admin/overview");
        let r = http
            .get(&overview)
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let csrf = r.json::<Value>().await.unwrap()["data"]["csrf_token"].clone();
        if let Some(previous) = before.replace(csrf) {
            assert_eq!(before.as_ref(), Some(&previous));
        }
        slots.push((process, url, overview));
    }
    let csrf = before.unwrap();
    let logout = format!("{}/api/hosted/v1/auth/admin/logout", slots[1].1);
    let ended = http
        .post(logout)
        .header("origin", origin)
        .header("cookie", &cookie)
        .header("x-relay-csrf", csrf.as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(ended.status(), StatusCode::OK);
    for (_, _, overview) in &slots {
        let r = http
            .get(overview)
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }
}

async fn verify_prerelease_history(
    cluster: &Cluster,
    bootstrap: &PgPool,
    config: &Config,
    cfg: &Path,
    origin: &str,
) -> String {
    sqlx::query("CREATE DATABASE fixture_prerelease OWNER fixture_migrator")
        .execute(bootstrap)
        .await
        .unwrap();
    let dsn = cluster
        .dsn(MIGRATOR)
        .replace("/postgres?", "/fixture_prerelease?");
    let previous = db::connect(config, &dsn).await.unwrap();
    let migrations = prerelease::migrations();
    let mut conn = previous.acquire().await.unwrap();
    sqlx::query("SELECT set_config('relay_hosted.initial_public_origin', $1, false)")
        .bind(origin)
        .execute(&mut *conn)
        .await
        .unwrap();
    migrations.run_to(1, &mut *conn).await.unwrap();
    drop(conn);
    let identity = || {
        sqlx::query_scalar::<_, String>("SELECT id::text FROM relay_hosted.installations")
            .fetch_one(&previous)
    };
    let previous_id = identity().await.unwrap();
    let history = || {
        sqlx::query_as::<_, (i64, bool, Vec<u8>)>(
            "SELECT version,success,checksum FROM relay_hosted._sqlx_migrations ORDER BY version",
        )
        .fetch_all(&previous)
    };
    let original_history = history().await.unwrap();
    assert_eq!(original_history.len(), 1);
    assert_eq!(
        db::upgrade_plan(&previous, origin).await,
        Err("migration history does not match this binary")
    );
    assert_eq!(
        db::migrate(&previous, origin).await,
        Err("migration failed")
    );
    assert_eq!(history().await.unwrap(), original_history);

    migrations.run_to(19, &previous).await.unwrap();
    let (item, offer, draft) = legacy_text_listing(&previous).await;
    purchase_budget_upgrade::seed_legacy(&previous, offer).await;
    migrations.run_to(20, &previous).await.unwrap();
    let late_purchase = purchase_budget_upgrade::seed_priced(&previous, item, offer).await;
    migrations.run_to(23, &previous).await.unwrap();
    let retained = purchase_budget_upgrade::seed_late_usage(&previous, offer).await;
    migrations.run_to(33, &previous).await.unwrap();
    let legacy_method: Uuid = sqlx::query_scalar(
        "WITH merchant AS (
            INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
            VALUES ('fixture','sandbox','legacy-checkout') RETURNING id
         )
         INSERT INTO relay_hosted.checkout_methods(merchant_binding_id,method_code,label,position,
            min_credit_minor,max_credit_minor,fee_minor)
         SELECT id,'card','Legacy card',0,1000,2000,50 FROM merchant RETURNING id",
    )
    .fetch_one(&previous)
    .await
    .unwrap();
    migrations.run_to(35, &previous).await.unwrap();
    let checkpoint = legacy_wallet(&previous, retained.0).await;
    migrations.run(&previous).await.unwrap();
    let migrated_history = history().await.unwrap();
    let profile = cluster.role_file("prerelease_profile");
    fs::write(&profile, dsn).unwrap();
    assert_eq!(
        db::check_installation(&previous, origin).await,
        Err(db::InstallationError::Incompatible)
    );
    let mismatch = db::upgrade_plan(&previous, origin).await.unwrap_err();
    assert!(matches!(
        mismatch,
        "database schema is newer than this binary"
            | "migration history does not match this binary"
    ));
    for (command, reason) in [("upgrade-check", mismatch), ("migrate", "migration failed")] {
        let refused = cluster
            .cli(MIGRATOR, cfg)
            .env("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE", &profile)
            .arg(command)
            .output()
            .unwrap();
        assert!(
            !refused.status.success(),
            "{command} accepted prerelease history"
        );
        assert_eq!(
            String::from_utf8_lossy(&refused.stderr).trim(),
            format!("relay-hosted: {reason}")
        );
    }
    assert_eq!(history().await.unwrap(), migrated_history);
    assert_eq!(legacy_wallet(&previous, retained.0).await, checkpoint);
    let (reserve, ledger): (i64, bool) = sqlx::query_as(
        "SELECT w.refund_reserved_micro_usd,EXISTS(SELECT FROM relay_hosted.ledger_accounts a
             WHERE a.workspace_id=w.workspace_id AND a.account_kind='customer_refund_reserved')
         FROM relay_hosted.wallets w WHERE w.workspace_id=$1",
    )
    .bind(retained.0)
    .fetch_one(&previous)
    .await
    .unwrap();
    assert_eq!((reserve, ledger), (0, true));
    let legacy_terms: (String, i32, i32, bool) = sqlx::query_as(
        "SELECT fee_payer,fee_minor,merchant_fee_minor,disabled_at IS NULL
        FROM relay_hosted.checkout_methods WHERE id=$1",
    )
    .bind(legacy_method)
    .fetch_one(&previous)
    .await
    .unwrap();
    assert_eq!(legacy_terms, ("customer".into(), 50, 0, true));
    let rule: (bool, bool, i64, Option<i64>, Uuid, Value) = sqlx::query_as(
        "SELECT admitted,enabled,revision,purchase_revision,last_offer,draft FROM relay_hosted.text_model_rules WHERE id=$1",
    )
    .bind(item)
    .fetch_one(&previous)
    .await
    .unwrap();
    assert_eq!(rule, (true, false, 4, None, offer, draft));
    let publications: Vec<(String, String, i64, Uuid, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT installation_id::text,model,revision,terms_offer_id,enabled,operation_id
         FROM relay_hosted.text_publication_revisions",
    )
    .fetch_all(&previous)
    .await
    .unwrap();
    assert_eq!(
        publications,
        vec![(
            previous_id.clone(),
            "fixture-legacy".into(),
            1,
            offer,
            false,
            None
        )]
    );
    let listed: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM relay_hosted.active_text_listings)")
            .fetch_one(&previous)
            .await
            .unwrap();
    assert!(!listed);
    assert_eq!(identity().await.unwrap(), previous_id);
    purchase_budget_upgrade::check(&previous, origin, offer, late_purchase).await;
    purchase_budget_upgrade::check_late_usage(&previous, retained).await;
    previous_id
}

async fn verify_upgrade_plan(db: &PgPool, origin: &str) -> i64 {
    let plan = db::upgrade_plan(db, origin).await.unwrap();
    assert_eq!(plan.installed, plan.target);
    assert!(plan.pending.is_empty());
    assert_eq!(
        db::upgrade_plan(db, "https://other.example").await,
        Err("incompatible installation or public origin")
    );
    assert_eq!(
        db::migrate(db, "https://other.example").await,
        Err("installation origin mismatch")
    );
    let mark = |success: bool| {
        sqlx::query("UPDATE relay_hosted._sqlx_migrations SET success=$1 WHERE version=1")
            .bind(success)
            .execute(db)
    };
    assert_eq!(mark(false).await.unwrap().rows_affected(), 1);
    assert_eq!(
        db::upgrade_plan(db, origin).await,
        Err("migration history contains a failed migration")
    );
    assert_eq!(mark(true).await.unwrap().rows_affected(), 1);

    let checksum: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM relay_hosted._sqlx_migrations WHERE version=1")
            .fetch_one(db)
            .await
            .unwrap();
    sqlx::query("UPDATE relay_hosted._sqlx_migrations SET checksum='\\x01' WHERE version=1")
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        db::upgrade_plan(db, origin).await,
        Err("migration history does not match this binary")
    );
    assert_eq!(
        db::check_installation(db, origin).await,
        Err(db::InstallationError::Incompatible)
    );
    let (description, installed_on, execution_time): (String, String, i64) = sqlx::query_as(
        "DELETE FROM relay_hosted._sqlx_migrations WHERE version=1
         RETURNING description,installed_on::text,execution_time",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(
        db::upgrade_plan(db, origin).await,
        Err(if plan.target == 1 {
            "migration history is empty"
        } else {
            "migration history does not match this binary"
        })
    );
    sqlx::query(
        "INSERT INTO relay_hosted._sqlx_migrations
         (version,description,installed_on,success,checksum,execution_time)
         VALUES (1,$1,$2::text::timestamptz,true,$3,$4)",
    )
    .bind(description)
    .bind(installed_on)
    .bind(checksum)
    .bind(execution_time)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(db::upgrade_plan(db, origin).await.unwrap(), plan);
    plan.target
}

async fn legacy_wallet(db: &PgPool, workspace: Uuid) -> (i64, i64, i64, Uuid) {
    sqlx::query_as(
        "SELECT w.available_micro_usd,w.reserved_micro_usd,w.revision,j.id
         FROM relay_hosted.wallets w JOIN relay_hosted.journal_transactions j USING(workspace_id)
         WHERE w.workspace_id=$1 AND j.operation_kind='payment_credit'",
    )
    .bind(workspace)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn legacy_text_listing(db: &PgPool) -> (Uuid, Uuid, Value) {
    sqlx::raw_sql(
        "WITH actor AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
         owner AS (INSERT INTO relay_hosted.admin_assignments(user_id,role) SELECT id,'owner' FROM actor RETURNING user_id),
         issuer AS (INSERT INTO relay_hosted.identity_providers VALUES
             (gen_random_uuid(),'https://identity.example','fixture',decode(repeat('01',32),'hex')) RETURNING id),
         scope AS (INSERT INTO relay_hosted.configuration_revisions SELECT gen_random_uuid(),2,1,'qualification',
             'verify_customer_access',owner.user_id,issuer.id,ARRAY[gen_random_uuid()],now(),now()+interval '1 hour'
             FROM owner,issuer RETURNING id)
         UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=(SELECT id FROM scope);
         INSERT INTO relay_hosted.vault_bindings SELECT id,1,decode(repeat('02',32),'hex') FROM relay_hosted.installations;
         INSERT INTO relay_hosted.connection_secret_slots SELECT installation_id,gen_random_uuid(),'provider',1,
             gen_random_uuid(),decode(repeat('03',32),'hex') FROM relay_hosted.vault_bindings;
         INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
             base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until)
         SELECT gen_random_uuid(),s.qualification_scope_ref,v.connection_id,1,0,false,'http://127.0.0.1:38888/v1',
             'fixture-legacy','Fixture',4000,64,1,0,65,now()+interval '30 minutes'
         FROM relay_hosted.connection_secret_slots v JOIN relay_hosted.service_control s USING(installation_id);
         INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
             max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
         SELECT gen_random_uuid(),id,scope_id,source_id,provider_revision,base_url,model,1,max_input_bytes,max_output_tokens,
             tokens_per_byte,overhead_tokens,0,0,0,close_after_s FROM relay_hosted.text_inventory;
         INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,revision,admitted,draft,last_offer,enabled,first_live_revision)
         SELECT inventory_id,scope_id,model,3,true,relay_hosted.text_rates(o),id,true,revision FROM relay_hosted.text_offers o;",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query_as("SELECT l.item,l.id,relay_hosted.text_rates(o) FROM relay_hosted.active_text_listings l JOIN relay_hosted.text_offers o USING(id)")
        .fetch_one(db)
        .await
        .unwrap()
}
