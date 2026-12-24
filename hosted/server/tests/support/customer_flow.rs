use crate::{payment, support};
#[path = "checkout_flow.rs"]
mod checkout;
#[path = "device.rs"]
mod device;
#[path = "funded_fixture.rs"]
mod funded;
#[path = "service_notice.rs"]
mod notices;
#[path = "refund_flow.rs"]
mod refunds;

use sqlx::PgPool;
use std::{
    fs,
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use support::{Cluster, Process};
use uuid::Uuid;
use zenith_relay_hosted::{
    access::qualified_workspace,
    config::Config,
    db,
    payments::{CreditError, reconcile_paid},
};

pub(super) async fn checkpoint(browser: &mut Process, path: &Path) {
    tokio::time::timeout(Duration::from_secs(75), async {
        while !path.is_file() {
            assert!(
                browser.0.try_wait().unwrap().is_none(),
                "customer browser exited before checkpoint"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("customer journey timed out");
}

pub async fn journey(with_inference: bool) {
    run_journey(with_inference, false).await;
}

pub async fn run_journey(with_inference: bool, runtime_workspace: bool) {
    run_journey_mode(with_inference, runtime_workspace, "customer-identity").await;
}

pub async fn run_journey_mode(with_inference: bool, runtime_workspace: bool, mode: &str) {
    let c = Cluster::new();
    let admin = PgPool::connect(&c.dsn("fixture_boot")).await.unwrap();
    c.create_logins(
        &admin,
        &[
            "fixture_migrator",
            "fixture_setup",
            "fixture_runtime",
            "fixture_payments",
            "fixture_vault",
            "fixture_inference",
            "fixture_qualifier",
        ],
    )
    .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let port = support::port();
    let issuer_port = (0..).map(|_| support::port()).find(|p| *p != port).unwrap();
    let origin = format!("http://localhost:{port}");
    let issuer = format!("http://127.0.0.1:{issuer_port}");
    let provider = Uuid::new_v4();
    let cfg = c.temp.path().join("identity.toml");
    let mut toml = include_str!("../../config.example.toml")
        .replace("1443", &port.to_string())
        .replace("# support = ", "support = ")
        + &format!(
            "\n[customer_oidc]\nid=\"{provider}\"\nissuer=\"{issuer}\"\nclient_id=\"relay-fixture\"\n\
         authorization_endpoint=\"{issuer}/authorize\"\ntoken_endpoint=\"{issuer}/token\"\njwks_uri=\"{issuer}/keys\"\n\
         show_as_email=true\n"
        );
    if with_inference {
        toml.push_str(
            "\n[public_pricing]\nenabled=true\n\
             [diagnostics.capture]\nmax_events=16\nmax_bytes=4096\nmax_events_per_second=16\n",
        );
    }
    fs::write(&cfg, &toml).unwrap();
    let config = Config::parse(&toml).unwrap();
    let migrator = db::connect(&config, &c.dsn("fixture_migrator"))
        .await
        .unwrap();
    db::migrate(&migrator, &origin).await.unwrap();
    if runtime_workspace {
        db::enable_runtime_workspace(&migrator, &origin)
            .await
            .unwrap();
    }
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime,fixture_setup;
         GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime,fixture_setup;
         GRANT SELECT ON relay_hosted.pending_owner TO fixture_setup;
         GRANT EXECUTE ON FUNCTION relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint) TO fixture_setup;",
    ).execute(&migrator).await.unwrap();
    for sql in [
        include_str!("../../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime"),
        include_str!("../../payment-grants.sql").replace(":\"payment_role\"", "fixture_payments"),
        include_str!("../../vault-grants.sql").replace(":\"vault_role\"", "fixture_vault"),
        include_str!("../../inference-grants.sql")
            .replace(":\"inference_role\"", "fixture_inference"),
        include_str!("../../qualification-grants.sql")
            .replace(":\"qualification_role\"", "fixture_qualifier"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&migrator)
            .await
            .unwrap();
    }
    let code_dir = c.temp.path().join("enrollment");
    let exchange = c.temp.path().join("checkpoints");
    let key_file = c.temp.path().join("digest-key");
    fs::create_dir(&code_dir).unwrap();
    fs::create_dir(&exchange).unwrap();
    fs::write(&key_file, [31; 32]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&code_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist = support::fixture_files::browser_dist();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let mut setup = Process(
        c.cli("fixture_setup", &cfg)
            .arg("setup-owner")
            .arg("--web-dist")
            .arg(&dist)
            .arg("--code-dir")
            .arg(&code_dir)
            .spawn()
            .unwrap(),
    );
    support::ready(&mut setup, &http, &format!("{origin}/setup/owner")).await;
    let code = support::fixture_files::setup_code(&code_dir);
    let mut browser = Process(
        Command::new("bun")
            .current_dir(&web)
            .arg("tests/integration/owner-passkey.mjs")
            .arg(&origin)
            .arg(code)
            .arg(mode)
            .arg(&issuer)
            .arg(&exchange)
            .arg(if with_inference { "funded" } else { "identity" })
            .arg(if runtime_workspace {
                "runtime"
            } else {
                "reviewed"
            })
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            if let Some(exit) = setup.0.try_wait().unwrap() {
                assert!(exit.success());
                break;
            }
            assert!(browser.0.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let serve = || {
        let mut command = c.cli("fixture_runtime", &cfg);
        command.env("ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE", &key_file);
        if with_inference {
            command.env("ZENITH_RELAY_HOSTED_REFERRAL_BPS", "0");
        } else {
            command.env_remove("ZENITH_RELAY_HOSTED_REFERRAL_BPS");
        }
        Process(
            command
                .arg("serve")
                .arg("--web-dist")
                .arg(&dist)
                .spawn()
                .unwrap(),
        )
    };
    let mut server = serve();
    let config_url = format!("{origin}/api/hosted/v1/public/config");
    support::ready(&mut server, &http, &config_url).await;
    if mode == "customer-totp" {
        checkpoint(&mut browser, &exchange.join("totp-checked")).await;
        assert!(browser.0.wait().unwrap().success());
        drop(server);
        c.stop();
        return;
    }
    let paired = device::pair(&mut browser, &exchange, &origin, &admin).await;
    let counts = || {
        sqlx::query_as::<_,(i64,i64,i64,i64)>(
        "SELECT (SELECT count(*) FROM relay_hosted.users), (SELECT count(*) FROM relay_hosted.workspaces),
         (SELECT count(*) FROM relay_hosted.wallets), (SELECT count(*) FROM relay_hosted.identity_candidates)",
    ).fetch_one(&admin)
    };
    if !runtime_workspace {
        checkpoint(&mut browser, &exchange.join("review")).await;
        assert_eq!(counts().await.unwrap(), (1, 0, 0, 2));
        fs::write(exchange.join("approve"), []).unwrap();
    }
    let runtime = db::connect(&config, &c.dsn("fixture_runtime"))
        .await
        .unwrap();
    let notice = if with_inference {
        None
    } else {
        Some(
            notices::interrupt_publication(&admin, &runtime, &origin, &mut browser, &exchange)
                .await,
        )
    };
    checkpoint(&mut browser, &exchange.join("customers")).await;
    let [a, b]: [Uuid; 2] =
        zenith_relay_core::bounded_json::from_slice(&fs::read(exchange.join("customers")).unwrap())
            .unwrap();
    assert_ne!(a, b);
    assert_eq!(counts().await.unwrap(), (3, 2, 2, 0));
    let confirmations = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT count(*),count(a.id) FROM relay_hosted.configuration_revisions c
             LEFT JOIN relay_hosted.owner_action_approvals a ON a.id=c.approval_id AND a.operation_id=c.id
             AND a.purpose='service_transition' AND a.consumed_at IS NOT NULL",
        )
        .fetch_one(&admin)
    };
    assert_eq!(
        confirmations().await.unwrap(),
        (1, i64::from(!runtime_workspace))
    );
    payment::assert_wallet(&admin, a, 0, 0).await;
    payment::assert_wallet(&admin, b, 0, 0).await;
    let payments = async || {
        db::connect(&config, &c.dsn("fixture_payments"))
            .await
            .unwrap()
    };
    let worker = payments().await;
    let mut merchant =
        payment::Adapter::new(&admin, "sandbox", payment::Adapter::signing_key()).await;
    // Keep the reviewed-scope control independent of checkout. The persistent
    // workspace follows one payment through inference, a refund and restart.
    if with_inference && !runtime_workspace {
        payment::invoice(&admin, a, merchant.binding, "customer-top-up", 10_000_000).await;
        let rejected = merchant.paid("paid", "customer-top-up").tamper();
        assert_eq!(
            reconcile_paid(&worker, &merchant, &rejected).await,
            Err(CreditError::Unverified)
        );
        let receipt = reconcile_paid(
            &worker,
            &merchant,
            &merchant.paid("paid", "customer-top-up"),
        )
        .await
        .unwrap();
        merchant.rotate_key();
        assert_eq!(
            reconcile_paid(
                &worker,
                &merchant,
                &merchant.paid("paid", "customer-top-up")
            )
            .await,
            Ok(receipt)
        );
    } else {
        checkout::run(
            &admin,
            (worker, &payments),
            &origin,
            &merchant,
            &mut browser,
            &exchange,
            (a, b),
        )
        .await;
    }
    fs::write(exchange.join("funded"), []).unwrap();
    if !with_inference {
        refunds::run(
            &admin,
            &payments,
            merchant.binding,
            &mut browser,
            &exchange,
            a,
            10_000_000,
        )
        .await;
    }
    checkpoint(&mut browser, &exchange.join("keys-issued")).await;
    let mut pipe = browser.0.stdout.take().unwrap();
    let mut read_key = || {
        let mut raw = zeroize::Zeroizing::new([0_u8; 101]);
        pipe.read_exact(raw.as_mut()).unwrap();
        zeroize::Zeroizing::new(std::str::from_utf8(raw.as_ref()).unwrap().to_owned())
    };
    let original = read_key();
    let replacement = read_key();
    assert_eq!(
        qualified_workspace(&admin, &origin, &original)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        qualified_workspace(&admin, &origin, &replacement)
            .await
            .unwrap(),
        Some(a)
    );
    for query in [
        "SELECT key_id FROM relay_hosted.customer_key_rotations",
        "SELECT relay_hosted.customer_key_for_operation(gen_random_uuid(),gen_random_uuid())",
        "SELECT verifier FROM relay_hosted.management_devices",
        "SELECT id FROM relay_hosted.customer_sessions",
        "SELECT operation_id FROM relay_hosted.customer_access_changes",
        "SELECT relay_hosted.replay_customer_access('http://localhost:1443',gen_random_uuid(),gen_random_uuid(),'[]')",
        "SELECT relay_hosted.connection_page(gen_random_uuid(),NULL::uuid)",
        "SELECT operation FROM relay_hosted.device_changes",
        "SELECT confirmed_by_passkey_id FROM relay_hosted.text_rule_changes",
        "SELECT limit_micro_usd FROM relay_hosted.text_purchase_limit_changes",
        "SELECT relay_hosted.lock_supply_signer(gen_random_uuid(),decode('00','hex'))",
        "SELECT accounted_micro_usd FROM relay_hosted.text_purchase_periods",
        "SELECT valued_micro_usd FROM relay_hosted.text_late_usage",
        "SELECT percent FROM relay_hosted.text_source_markups",
        "SELECT inputs FROM relay_hosted.text_sale_reviews",
        "SELECT message FROM relay_hosted.service_notices",
        "SELECT user_id FROM relay_hosted.service_notice_inbox",
        "SELECT actor_id FROM relay_hosted.service_notice_operations",
        "SELECT merchant_reference FROM relay_hosted.payment_intents",
        "SELECT * FROM relay_hosted.claim_checkout_invoice(gen_random_uuid())",
        "SELECT handoff FROM relay_hosted.checkout_resume_checks",
        "SELECT * FROM relay_hosted.claim_checkout_resume(gen_random_uuid())",
        "SELECT relay_hosted.finish_checkout_resume(gen_random_uuid(),gen_random_uuid(),gen_random_uuid(),NULL)",
        "SELECT provider_reference FROM relay_hosted.payment_refunds",
        "SELECT actor_id FROM relay_hosted.payment_refund_reviews",
        "SELECT relay_hosted.lock_owner_payment_session('http://127.0.0.1', decode(repeat('00',32),'hex'))",
        "SELECT * FROM relay_hosted.claim_payment_refund(gen_random_uuid())",
        "SELECT * FROM relay_hosted.pending_refund_lookups(gen_random_uuid(),NULL::uuid)",
        "SELECT * FROM relay_hosted.refund_for_lookup(gen_random_uuid(),gen_random_uuid())",
        // Constant NULL arguments can short-circuit a STRICT scalar function
        // before permission checks. Exercise a call with actual arguments.
        "SELECT relay_hosted.observe_payment_refund(gen_random_uuid(),gen_random_uuid(),'invoice','USD',1,'refund',true)",
    ] {
        let error = sqlx::query(query).execute(&runtime).await.expect_err(query);
        assert_eq!(
            error.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("42501"),
            "{query}"
        );
    }
    assert!(
        qualified_workspace(&runtime, &origin, &replacement)
            .await
            .is_err()
    );
    fs::write(exchange.join("keys-verified"), []).unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT to_regprocedure('relay_hosted.read_customer_sessions(text,uuid,bytea,bytea)') IS NULL",
        )
        .fetch_one(&runtime)
        .await
        .unwrap()
    );
    if with_inference {
        checkpoint(&mut browser, &exchange.join("funding-keys")).await;
        let b_key = read_key();
        funded::run(
            &c,
            &cfg,
            &config,
            &admin,
            a,
            b,
            &replacement,
            &b_key,
            &paired,
            &mut browser,
            async || {
                server.0.kill().unwrap();
                server.0.wait().unwrap();
                server = serve();
                support::ready(&mut server, &http, &config_url).await;
            },
        )
        .await;
        fs::write(exchange.join("charge-complete"), []).unwrap();
        if runtime_workspace {
            payment::assert_wallet(&admin, a, 8_799_400, 14).await;
            refunds::run(
                &admin,
                &payments,
                merchant.binding,
                &mut browser,
                &exchange,
                a,
                8_799_400,
            )
            .await;
            funded::assert_after_refund(&admin, a).await;
        }
    }
    checkpoint(&mut browser, &exchange.join("restart")).await;
    assert_eq!(
        qualified_workspace(&admin, &origin, &original)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        qualified_workspace(&admin, &origin, &replacement)
            .await
            .unwrap(),
        Some(a)
    );
    // Release the control lease before testing startup with the wrong key.
    drop(server);
    fs::write(&key_file, [57; 32]).unwrap();
    let wrong_key = c
        .cli("fixture_runtime", &cfg)
        .env("ZENITH_RELAY_HOSTED_DIGEST_KEY_FILE", &key_file)
        .arg("serve")
        .arg("--web-dist")
        .arg(&dist)
        .output()
        .unwrap();
    assert!(!wrong_key.status.success());
    assert!(
        String::from_utf8_lossy(&wrong_key.stderr)
            .contains("customer identity registration or digest key does not match")
    );
    fs::write(&key_file, [31; 32]).unwrap();
    let mut server = serve();
    support::ready(&mut server, &http, &config_url).await;
    let inventory = paired.connections(None).await.unwrap();
    device::assert_observations(&paired).await;
    assert_eq!(inventory.items.len(), if with_inference { 32 } else { 0 });
    if with_inference {
        let after = inventory
            .next_after
            .expect("cursor for the remaining sources");
        let tail = paired.connections(Some(after)).await.unwrap();
        assert_eq!(tail.items.len(), 1);
        assert_eq!(tail.items[0].label.as_deref(), Some("Test connection"));
        assert!(tail.next_after.is_none());
    } else {
        assert!(inventory.next_after.is_none());
    }
    device::reject_customer_case(&http, &origin, &paired, a).await;
    fs::write(exchange.join("restarted"), []).unwrap();
    checkpoint(&mut browser, &exchange.join("after-restart")).await;
    if let Some(id) = notice {
        notices::expire_private_notice(&admin, &runtime, &mut browser, &exchange, id).await;
    }
    assert_eq!(
        qualified_workspace(&admin, &origin, &replacement)
            .await
            .unwrap(),
        Some(a)
    );
    checkpoint(&mut browser, &exchange.join("suspension-checked")).await;
    assert_eq!(
        qualified_workspace(&admin, &origin, &replacement)
            .await
            .unwrap(),
        None
    );
    let changes: Vec<(String, i64, bool)> = sqlx::query_as(
        "SELECT c.action,c.expected_revision,a.id IS NOT NULL FROM relay_hosted.customer_access_changes c
         LEFT JOIN relay_hosted.owner_action_approvals a ON a.id=c.approval_id AND a.operation_id=c.operation_id
         AND a.owner_id=c.actor_id AND a.purpose='customer_access' AND a.consumed_at IS NOT NULL
         WHERE c.workspace_id=$1 ORDER BY c.expected_revision",
    )
    .bind(a)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(
        changes,
        [
            ("suspend".into(), 1, true),
            ("reinstate".into(), 2, true),
            ("close".into(), 3, true)
        ]
    );
    let session_count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM relay_hosted.customer_sessions")
            .fetch_one(&admin)
    };
    let sessions_before_expiry = session_count().await.unwrap();
    let candidates_after_pause = if runtime_workspace {
        fs::write(exchange.join("check-maintenance"), []).unwrap();
        checkpoint(&mut browser, &exchange.join("maintenance-read")).await;
        let state: (String, bool, bool, i64, i64, bool) = sqlx::query_as(
            "SELECT mode,runtime_enabled,customer_api_enabled,revision,admission_epoch,
                 qualification_scope_ref IS NOT DISTINCT FROM
                     (SELECT id FROM relay_hosted.configuration_revisions WHERE reason_code='initialize_runtime')
             FROM relay_hosted.service_control",
        ).fetch_one(&admin).await.unwrap();
        // Turning customer API admission off and on fences requests without changing the service revision.
        assert_eq!(state, ("qualification".into(), true, true, 4, 6, true));
        assert_eq!(confirmations().await.unwrap(), (3, 2));
        assert_eq!(counts().await.unwrap(), (3, 2, 2, 0));
        assert!(browser.0.wait().unwrap().success());
        funded::assert_after_refund(&admin, a).await;
        payment::assert_wallet(&admin, b, 0, 0).await;
        drop(server);
        c.stop();
        return;
    } else if with_inference {
        fs::write(exchange.join("check-maintenance"), []).unwrap();
        checkpoint(&mut browser, &exchange.join("maintenance-read")).await;
        assert_eq!(counts().await.unwrap(), (3, 2, 2, 2));
        2
    } else {
        0
    };
    sqlx::query("UPDATE relay_hosted.configuration_revisions SET expires_at=created_at WHERE mode='qualification'")
        .execute(&admin).await.unwrap();
    fs::write(exchange.join("scope-expired"), []).unwrap();
    checkpoint(&mut browser, &exchange.join("paused")).await;
    assert_eq!(
        session_count().await.unwrap(),
        sessions_before_expiry + i64::from(with_inference)
    );
    assert_eq!(confirmations().await.unwrap(), (2, 2));
    assert_eq!(
        paired.connections(None).await.err(),
        Some("device_not_authorized")
    );
    device::assert_revoked(&paired).await;
    assert!(browser.0.wait().unwrap().success());
    assert_eq!(counts().await.unwrap(), (3, 2, 2, candidates_after_pause));
    if with_inference {
        payment::assert_wallet(&admin, a, 8_799_400, 14).await;
    } else {
        payment::assert_wallet(&admin, a, 8_000_000, 5).await;
    }
    payment::assert_wallet(&admin, b, 0, 0).await;
    assert_eq!(
        sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT mode,revision,admission_epoch FROM relay_hosted.service_control"
        )
        .fetch_one(&admin)
        .await
        .unwrap(),
        ("maintenance".into(), 3, 3)
    );
    drop(server);
    c.stop();
}
