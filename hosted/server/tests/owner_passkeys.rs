mod support;

use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgPool;
use std::{fs, io::Write, path::Path, process::Command, time::Duration};
use support::{Cluster, Process, fixture_files::setup_code, ready};
use uuid::Uuid;
use zenith_relay_hosted::db;

const RUNTIME: &str = "fixture_runtime";
const SETUP: &str = "fixture_setup";

#[cfg(feature = "local-account-workspace")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL, built web assets and Chromium"]
async fn local_accounts_import_and_sign_in_use_the_real_hosted_workspace() {
    journey("local-accounts", false).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, built web assets and Chromium"]
async fn backup_passkey_is_proven_and_last_two_revocations_cannot_both_succeed() {
    let (cluster, admin) = journey("manage-passkeys", false).await;
    let state: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.active_owner_credentials),
            (SELECT count(*) FROM relay_hosted.admin_credentials),
            (SELECT count(*) FROM relay_hosted.owner_passkey_changes WHERE action='added'),
            (SELECT count(*) FROM relay_hosted.owner_passkey_changes WHERE action='revoked'),
            (SELECT count(*) FROM relay_hosted.admin_sessions s JOIN relay_hosted.admin_credentials k USING (credential_id)
                WHERE k.revoked_at IS NOT NULL)",
    ).fetch_one(&admin).await.unwrap();
    assert_eq!(state, (1, 2, 1, 1, 0));
    assert!(
        sqlx::query("DELETE FROM relay_hosted.owner_passkey_changes")
            .execute(&admin)
            .await
            .is_err()
    );

    for (lifetime, expected) in [(0_i64, "expired"), (10_000, "last_passkey")] {
        let result: String = sqlx::query_scalar(
            "SELECT relay_hosted.change_owner_passkey(i.public_origin,s.verifier,s.user_id,
                CASE WHEN $1=0 THEN 0 ELSE floor(extract(epoch FROM clock_timestamp())*1000)::bigint+$1 END,
                k.passkey_id,NULL,NULL,NULL)
             FROM relay_hosted.installations i JOIN relay_hosted.admin_sessions s ON s.user_id=i.owner_user_id
             JOIN relay_hosted.admin_credentials k USING (credential_id) WHERE k.revoked_at IS NULL LIMIT 1",
        ).bind(lifetime).fetch_one(&admin).await.unwrap();
        assert_eq!(result, expected);
    }

    admin.close().await;
    cluster.stop();
    cluster.start();
    let restarted = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let state: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.active_owner_credentials),
            (SELECT count(*) FROM relay_hosted.owner_passkey_changes)",
    )
    .fetch_one(&restarted)
    .await
    .unwrap();
    assert_eq!(state, (1, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, built web assets and Chromium"]
async fn owner_totp_requires_both_proofs_and_does_not_replay_codes() {
    let (_cluster, admin) = journey("owner-totp", true).await;
    let state: (i64, i64, i64, Vec<String>) = sqlx::query_as(
        "SELECT u.authorization_epoch,a.login_revision,
            (SELECT count(*) FROM relay_hosted.owner_totp_factors),
            (SELECT array_agg(action ORDER BY at) FROM relay_hosted.owner_totp_changes)
         FROM relay_hosted.users u JOIN relay_hosted.admin_assignments a ON a.user_id=u.id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    let actions = vec!["enabled".into(), "replaced".into(), "disabled".into()];
    assert_eq!(state, (1, 4, 0, actions));
    assert!(
        sqlx::query("DELETE FROM relay_hosted.owner_totp_changes")
            .execute(&admin)
            .await
            .is_err()
    );
}

async fn journey(mode: &str, totp: bool) -> (Cluster, PgPool) {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster.create_logins(&admin, &[SETUP, RUNTIME]).await;
    let bind = support::port();
    let local_accounts = mode == "local-accounts";
    let edge_port = local_accounts.then(|| {
        std::iter::repeat_with(support::port)
            .find(|port| *port != bind)
            .unwrap()
    });
    let origin = match edge_port {
        Some(port) => format!("https://localhost:{port}"),
        None => format!("http://localhost:{bind}"),
    };
    let cfg = cluster.temp.path().join("server.toml");
    fs::write(
        &cfg,
        include_str!("../config.example.toml")
            .replace("http://localhost:1443", &origin)
            .replace("127.0.0.1:1443", &format!("127.0.0.1:{bind}")),
    )
    .unwrap();
    db::migrate(&admin, &origin).await.unwrap();
    if local_accounts {
        db::enable_runtime_workspace(&admin, &origin).await.unwrap();
    }
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime,fixture_setup;
         GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime,fixture_setup;
         GRANT SELECT ON relay_hosted.pending_owner TO fixture_setup;
         GRANT EXECUTE ON FUNCTION relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint) TO fixture_setup;",
    ).execute(&admin).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../runtime-grants.sql").replace(":\"runtime_role\"", RUNTIME),
    ))
    .execute(&admin)
    .await
    .unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT NOT has_table_privilege('fixture_runtime','relay_hosted.admin_credentials','SELECT,INSERT,UPDATE')
            AND NOT has_table_privilege('fixture_runtime','relay_hosted.owner_passkey_changes','SELECT,INSERT')
            AND NOT has_table_privilege('fixture_runtime','relay_hosted.owner_totp_factors','SELECT,INSERT,UPDATE')
            AND NOT has_table_privilege('fixture_runtime','relay_hosted.owner_action_approvals','SELECT,INSERT,UPDATE')
            AND NOT has_function_privilege('fixture_runtime','relay_hosted.confirm_owner_operation(relay_hosted.admin_sessions,bytea,bigint,bigint,boolean,boolean,bigint,text,uuid)','EXECUTE')
            AND NOT has_function_privilege('fixture_runtime','relay_hosted.insert_owner_session(uuid,bytea,bigint,bigint,bytea,timestamptz)','EXECUTE')
            AND NOT has_function_privilege('fixture_setup','relay_hosted.claim_owner_totp_check(text,uuid,uuid)','EXECUTE')
            AND NOT has_function_privilege('fixture_setup','relay_hosted.owner_passkey_context(text,bytea)','EXECUTE')",
    ).fetch_one(&admin).await.unwrap());

    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = support::fixture_files::browser_dist();
    let setup_dir = tempfile::tempdir_in(cluster.temp.path()).unwrap();
    let exchange = tempfile::tempdir_in(cluster.temp.path()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(setup_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3));
    let tls = edge_port.map(|port| {
        let cert = cluster.temp.path().join("edge.pem");
        let key = cluster.temp.path().join("edge-key.pem");
        support::fixture_files::self_signed_server_certificate("localhost", &cert, &key);
        let edge = Process(
            Command::new("bun")
                .current_dir(&web)
                .arg("tests/integration/source-copy-edge.mjs")
                .args([port.to_string(), bind.to_string(), "-".into()])
                .arg(&cert)
                .arg(&key)
                .spawn()
                .unwrap(),
        );
        (cert, edge)
    });
    if let Some((cert, _)) = &tls {
        let cert = reqwest::Certificate::from_pem(&fs::read(cert).unwrap()).unwrap();
        http = http.https_only(true).tls_certs_only([cert]);
    }
    let http = http.build().unwrap();
    let accounts = local_accounts.then(support::fixture_files::private_root);
    #[cfg(feature = "local-account-workspace")]
    if local_accounts {
        use zenith_relay_vault_envelope::account_bundle::{SecretString, encrypt};
        let bundle = br#"{"format":"zenith","version":1,"accounts":[{
            "provider":"openai","name":"Protected fixture","oauth_client_kind":"siwc",
            "auth":{"type":"oauth","accessToken":"synthetic-protected-access"},
            "identity":{"email":"protected-notes@example.test"},
            "phone":"+12025550187","password":"synthetic-protected-note","2fa":"GEZDGNBVGY3TQOJQ",
            "siwc":{"issuer":"https://auth.openai.com","subject":"fixture-protected",
            "clientId":"oaiapp_fixture","hostId":"fixture-host","scopes":[]}
        }]}"#;
        fs::write(
            exchange.path().join("accounts.json.age"),
            encrypt(bundle, SecretString::from("fixture-file-password")).unwrap(),
        )
        .unwrap();
    }
    let mut setup = Process(
        cluster
            .cli(SETUP, &cfg)
            .args(["setup-owner", "--web-dist"])
            .arg(&dist)
            .arg("--code-dir")
            .arg(setup_dir.path())
            .spawn()
            .unwrap(),
    );
    ready(&mut setup, &http, &format!("{origin}/setup/owner")).await;
    let mut browser = Command::new("bun");
    browser
        .current_dir(&web)
        .args(["tests/integration/owner-passkey.mjs", &origin])
        .arg(setup_code(setup_dir.path()))
        .arg(mode)
        .arg(exchange.path());
    if let Some((cert, _)) = &tls {
        browser
            .env("RELAY_TEST_EDGE_CERT", cert)
            .env("NODE_EXTRA_CA_CERTS", cert);
    }
    let mut browser = Process(browser.spawn().unwrap());
    await_exit(&mut setup, 30).await;
    let mut key = tempfile::NamedTempFile::new_in(cluster.temp.path()).unwrap();
    let mut key_bytes = zeroize::Zeroizing::new([0_u8; 32]);
    SystemRandom::new().fill(key_bytes.as_mut()).unwrap();
    key.write_all(key_bytes.as_ref()).unwrap();
    drop(key_bytes);
    let serve = |use_key: bool, google_secret: Option<&Path>| {
        let mut cmd = cluster.cli(RUNTIME, &cfg);
        cmd.args(["serve", "--web-dist"]).arg(&dist);
        let variable = "ZENITH_RELAY_HOSTED_OWNER_TOTP_KEY_FILE";
        if use_key {
            cmd.env(variable, key.path());
        } else {
            cmd.env_remove(variable);
        }
        let accounts_dir = "RELAY_HOSTED_LOCAL_ACCOUNTS_DIR";
        let browser_key = "ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE";
        if let Some(accounts) = &accounts {
            cmd.env(accounts_dir, accounts.path())
                .env(browser_key, key.path())
                .env("ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE", key.path());
        } else {
            cmd.env_remove(accounts_dir).env_remove(browser_key);
        }
        let google_secret_file = "ZENITH_RELAY_HOSTED_CUSTOMER_GOOGLE_SECRET_FILE";
        if let Some(path) = google_secret {
            cmd.env(google_secret_file, path);
        } else {
            cmd.env_remove(google_secret_file);
        }
        Process(cmd.spawn().unwrap())
    };
    let config = format!("{origin}/api/hosted/v1/public/config");
    let mut server = serve(totp, None);
    ready(&mut server, &http, &config).await;
    if local_accounts {
        checkpoint(&mut browser, exchange.path(), "local-owner-signed-in").await;
        assert_local_api(&admin, false).await;
        let pool_models = format!("{origin}/api/hosted/v1/local-pool/v1/models");
        let pool_key = zeroize::Zeroizing::new(
            fs::read_to_string(accounts.as_ref().unwrap().path().join("pool.key")).unwrap(),
        );
        assert_eq!(
            http.get(&pool_models).send().await.unwrap().status(),
            reqwest::StatusCode::UNAUTHORIZED,
        );
        assert_eq!(
            http.get(&pool_models)
                .bearer_auth("synthetic-customer-key")
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::UNAUTHORIZED,
        );
        drop(server);
        server = serve(false, None);
        ready(&mut server, &http, &config).await;
        let models = http
            .get(&pool_models)
            .bearer_auth(pool_key.as_str())
            .send()
            .await
            .unwrap();
        assert_eq!(models.status(), reqwest::StatusCode::OK);
        assert_eq!(
            models.json::<serde_json::Value>().await.unwrap()["data"],
            serde_json::json!([]),
        );
        fs::write(exchange.path().join("local-owner-restarted"), []).unwrap();
    }
    if totp {
        checkpoint(&mut browser, exchange.path(), "totp-enabled").await;
        let saved: (i32, i64) = sqlx::query_as(
            "SELECT octet_length(sealed_seed),(SELECT count(*) FROM relay_hosted.admin_sessions)
             FROM relay_hosted.owner_totp_factors",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(saved, (52, 0));
        reject_stale_totp_completion(&admin).await;

        drop(server);
        server = serve(false, None);
        ready(&mut server, &http, &config).await;
        fs::write(exchange.path().join("totp-key-missing"), []).unwrap();
        checkpoint(&mut browser, exchange.path(), "totp-key-denied").await;
        drop(server);
        server = serve(true, None);
        ready(&mut server, &http, &config).await;
        fs::write(exchange.path().join("totp-key-restored"), []).unwrap();

        checkpoint(&mut browser, exchange.path(), "totp-rate-check").await;
        assert_eq!(
            sqlx::query_scalar::<_, i32>(
                "SELECT window_attempts FROM relay_hosted.owner_totp_factors"
            )
            .fetch_one(&admin)
            .await
            .unwrap(),
            10,
        );
        drop(server);
        server = serve(true, None);
        ready(&mut server, &http, &config).await;
        fs::write(exchange.path().join("totp-rate-restarted"), []).unwrap();
        checkpoint(&mut browser, exchange.path(), "totp-rate-denied").await;
        // Shift only the budget clock in the isolated database. Token time remains real.
        sqlx::query("UPDATE relay_hosted.owner_totp_factors SET window_started_at=clock_timestamp()-interval '2 minutes'")
            .execute(&admin).await.unwrap();
        fs::write(exchange.path().join("totp-rate-reset"), []).unwrap();
        checkpoint(&mut browser, exchange.path(), "recent-approval-checked").await;
        let approved: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.checkout_builder_operations o
             JOIN relay_hosted.owner_action_approvals a ON a.id=o.approval_id
             WHERE a.method='recent_totp' AND a.purpose='payment_method' AND a.operation_id=o.operation_id
                AND a.owner_id=o.actor_id AND a.consumed_at=o.applied_at AND a.session_tag IS NULL
                AND o.confirmed_by_passkey_id IS NULL",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(approved, 2);
        reject_mismatched_approvals(&admin).await;
        sqlx::query("UPDATE relay_hosted.admin_sessions SET verified_totp_at=verified_totp_at-interval '5 minutes'")
            .execute(&admin).await.unwrap();
        fs::write(exchange.path().join("recent-approval-aged"), []).unwrap();
    }
    await_exit(&mut browser, if totp { 80 } else { 50 }).await;
    if local_accounts {
        assert_local_api(&admin, true).await;
        drop(server);
        let provider = Uuid::new_v4();
        let issuer = "https://identity.example.test";
        let google_client = "fixture-local.apps.googleusercontent.com";
        let mut google_secret = tempfile::NamedTempFile::new_in(cluster.temp.path()).unwrap();
        google_secret
            .write_all(b"synthetic-local-google-secret")
            .unwrap();
        let mut settings = fs::OpenOptions::new().append(true).open(&cfg).unwrap();
        write!(
            settings,
            "\n[customer_oidc]\nid=\"{provider}\"\nissuer=\"{issuer}\"\nclient_id=\"fixture\"\n\
              authorization_endpoint=\"{issuer}/authorize\"\ntoken_endpoint=\"{issuer}/token\"\njwks_uri=\"{issuer}/keys\"\n\
              [customer_federation]\nid=\"{provider}\"\n[customer_federation.google]\nclient_id=\"{google_client}\"\n"
        )
        .unwrap();
        drop(settings);
        server = serve(false, Some(google_secret.path()));
        ready(&mut server, &http, &config).await;
        let data = http
            .get(&config)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        assert_eq!(
            data["data"]["login_methods"],
            serde_json::json!(["google", provider]),
        );
        assert_eq!(data["data"]["registration_open"], true);
        assert!(data["data"].get("local_cabinet").is_none());
        let auth = format!("{origin}/api/hosted/v1/auth/customer/google");
        let begin = http
            .post(format!("{auth}/begin"))
            .header(reqwest::header::ORIGIN, &origin)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        let destination =
            url::Url::parse(begin["data"]["authorization_url"].as_str().unwrap()).unwrap();
        assert_eq!(
            destination.origin().ascii_serialization(),
            "https://accounts.google.com"
        );
        assert_eq!(destination.path(), "/o/oauth2/v2/auth");
        let query: std::collections::HashMap<_, _> =
            destination.query_pairs().into_owned().collect();
        assert_eq!(query["redirect_uri"], format!("{auth}/callback"));
        assert_eq!(query["client_id"], google_client);
        let saved: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM relay_hosted.workspaces),
                (SELECT count(*) FROM relay_hosted.customer_keys),
                (SELECT count(*) FROM relay_hosted.configuration_revisions WHERE provider_id IS NOT NULL)",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(saved, (1, 1, 0));
    }
    drop(server);
    (cluster, admin)
}

async fn assert_local_api(db: &PgPool, enabled: bool) {
    let state: (bool, bool, String, i64) = sqlx::query_as(
        "SELECT s.customer_api_enabled,relay_hosted.qualified_key_workspace(i.public_origin,k.id,k.verifier) IS NOT NULL,
            s.mode,(SELECT count(*) FROM relay_hosted.workspaces)
         FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
         CROSS JOIN relay_hosted.customer_keys k WHERE k.label='Local cabinet fixture'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(state, (enabled, enabled, "qualification".into(), 1));
}

async fn reject_mismatched_approvals(db: &PgPool) {
    let mut tx = db.begin().await.unwrap();
    let (origin, tag, owner, factor, deadline, revision): (String, Vec<u8>, Uuid, Uuid, i64, i64) =
        sqlx::query_as(
            "SELECT i.public_origin,s.verifier,s.user_id,s.verified_totp_factor,
                    floor(extract(epoch FROM clock_timestamp())*1000)::bigint+60000,b.revision
             FROM relay_hosted.installations i JOIN relay_hosted.admin_sessions s ON s.user_id=i.owner_user_id
             CROSS JOIN relay_hosted.checkout_builder b",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE relay_hosted.checkout_builder SET checked_until=clock_timestamp()+interval '2 minutes'")
        .execute(&mut *tx).await.unwrap();
    let (approval, operation) = (Uuid::new_v4(), Uuid::new_v4());
    let issued: String = sqlx::query_scalar(
        "SELECT relay_hosted.issue_owner_action($1,$2,$3,$4,$5,$6,NULL,'payment_method',$7)",
    )
    .bind(&origin)
    .bind(&tag)
    .bind(owner)
    .bind(approval)
    .bind(deadline)
    .bind(factor)
    .bind(operation)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(issued, "issued");

    let payout: Uuid = sqlx::query_scalar(
        "WITH person AS (INSERT INTO relay_hosted.users (id) VALUES (gen_random_uuid()) RETURNING id),
         space AS (INSERT INTO relay_hosted.workspaces (owner_user_id) SELECT id FROM person RETURNING id)
         INSERT INTO relay_hosted.referral_payouts
            (workspace_id,operation_id,method,wallet_terms,amount_micro_usd,fee_micro_usd,requested_at,due_at,state)
         SELECT id,gen_random_uuid(),'usdt-tron','{}',50000000,3000000,now()-interval '2 days',
            now()-interval '1 day','processing' FROM space RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let result: String = sqlx::query_scalar(
        "SELECT relay_hosted.change_owner_referrals($1,$2,$3,'paid',$6,NULL,'fixture-transfer-reference',
            uuid_send($4),NULL,NULL,NULL,NULL,$5)",
    )
    .bind(&origin)
    .bind(&tag)
    .bind(operation)
    .bind(approval)
    .bind(deadline)
    .bind(payout)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(result, "expired");
    for (id, expected) in [(Uuid::new_v4(), "expired"), (operation, "applied")] {
        let result: String = sqlx::query_scalar(
            "SELECT relay_hosted.change_checkout_builder($1,$2,$3,$4,'publish',NULL,NULL,
                uuid_send($5),NULL,NULL,NULL,NULL,$6)",
        )
        .bind(&origin)
        .bind(&tag)
        .bind(id)
        .bind(revision)
        .bind(approval)
        .bind(deadline)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(result, expected);
    }
    tx.rollback().await.unwrap();
}

async fn reject_stale_totp_completion(db: &PgPool) {
    let results: Vec<String> = sqlx::query_scalar(
        "WITH stamp AS (SELECT extract(epoch FROM clock_timestamp()) AS seconds)
         SELECT relay_hosted.finish_owner_totp_login(c.public_origin,c.user_id,c.credential_id,NULL,
            c.installation_epoch,c.user_epoch,a.login_revision+case_.revision_delta,f.id,
            floor(stamp.seconds*1000)::bigint+case_.deadline_delta,
            greatest(f.last_step+1,floor(stamp.seconds/30)::bigint),
            decode(repeat('17',32),'hex'))
         FROM relay_hosted.active_owner_credentials c
         JOIN relay_hosted.admin_assignments a USING (user_id)
         JOIN relay_hosted.owner_totp_factors f ON f.owner_id=c.user_id
         CROSS JOIN stamp CROSS JOIN (VALUES (0,-1000),(-1,60000)) case_(revision_delta,deadline_delta)",
    )
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(results, ["expired", "expired"]);
}

async fn checkpoint(process: &mut Process, root: &Path, name: &str) {
    tokio::time::timeout(Duration::from_secs(55), async {
        while !root.join(name).is_file() {
            assert!(
                process.0.try_wait().unwrap().is_none(),
                "browser exited before {name}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("browser did not reach {name}"));
}

async fn await_exit(process: &mut Process, seconds: u64) {
    tokio::time::timeout(Duration::from_secs(seconds), async {
        loop {
            if let Some(status) = process.0.try_wait().unwrap() {
                assert!(status.success(), "fixture exited with {status}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("fixture did not finish");
}
