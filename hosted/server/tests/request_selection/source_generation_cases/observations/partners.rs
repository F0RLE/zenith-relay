use super::*;
use zenith_relay_core::providers::{client_profile::BehaviorProfile, partner::Provider};

#[test]
fn offline_authorization_methods_need_no_database_and_never_print_backend_values() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zenith-relay-hosted"))
        .arg("authorization-methods")
        .env(
            "ZENITH_RELAY_HOSTED_CONFIG",
            concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.toml"),
        )
        .env_remove("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE")
        .env("RELAY_GOOGLE_ULTRA_CLIENT_SECRET", "fixture-must-not-leak")
        .env("RELAY_GOOGLE_ULTRA_CLIENT_VERSION", "fixture-version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(result["intake_enabled"].is_boolean());
    let methods = result["authorization_methods"].as_array().unwrap();
    assert_eq!(methods.len(), 12);
    for entry in methods {
        if let Some(provider) = entry["connector"]["partner"].as_str() {
            assert_eq!(entry["readiness"], "issuer_settings_required");
            assert!(entry.get("endpoint").is_none());
            match provider {
                "google_ultra" => {
                    let settings = &entry["backend_settings"];
                    assert_eq!(settings[0]["name"], "RELAY_GOOGLE_ULTRA_CLIENT_SECRET");
                    assert_eq!(settings[0]["required_for"], "custom_client");
                    assert_eq!(settings[1]["name"], "RELAY_GOOGLE_ULTRA_CLIENT_VERSION");
                }
                "antigravity" => assert_eq!(
                    entry["backend_settings"][0]["name"],
                    "RELAY_ANTIGRAVITY_CLIENT_SECRET"
                ),
                _ => assert!(entry.get("backend_settings").is_none()),
            }
        }
    }
    assert!(!result.to_string().contains("fixture-"));
}

async fn grant<'a>(f: &'a Fixture, endpoint: &str) -> QuotaRefresh<'a> {
    let source = Uuid::new_v4();
    f.vault
        .put(source, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    let refresh = QuotaRefresh::new(f, source, endpoint, None).await;
    refresh.include().await;
    refresh
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn devin_seat_plan_and_quota_use_the_current_lease_not_customer_funds() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 78).await;
    let refresh = grant(&f, &Provider::Devin.hosted_endpoint().unwrap()).await;
    let source = refresh.source;
    let inventory = |tag: Vec<u8>| {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.owner_source_model_observation($1,$2,$3,'')",
        )
        .bind(SITE)
        .bind(tag)
        .bind(source)
        .fetch_one(&reader.pool)
    };
    let stamp = zenith_relay_core::unix_time_ms() - 1000;
    let plan = json!({"tier":"pro","startsAtMs":stamp-500,"endsAtMs":stamp+86400000});
    let mut seat = json!({"observedAtMs":stamp,"windows":[{
        "unit":"basis_points","limit":10000,"remaining":5700,"periodSeconds":86400,
        "resetAtMs":stamp+300000,
        "attribution":{"origin":"provider_counter","funding":"included","bucket":"daily"}
    }]});
    for (path, value) in [
        ("/remaining", json!(5701)),
        ("/periodSeconds", json!(604800)),
        ("/resetAtMs", json!(stamp + 604_800_000)),
        ("/attribution/bucket", json!("weekly")),
        ("/attribution/funding", json!("paid_credits")),
    ] {
        let mut bad = seat.clone();
        *bad["windows"][0].pointer_mut(path).unwrap() = value;
        refresh.record(bad).await;
    }
    let mut duplicate = seat.clone();
    duplicate["windows"] = json!([seat["windows"][0], seat["windows"][0]]);
    refresh.record(duplicate).await;
    let mut bad = seat.clone();
    bad["windows"][0]["remaining"] = json!(0);
    bad["windows"][0]["attribution"]["confirmedExhaustion"] = json!(true);
    refresh.record(bad).await;
    for bad in [
        json!({"tier":"private-user"}),
        json!({"tier":"pro","email":"private@example.test"}),
        json!({"startsAtMs":1000,"endsAtMs":900}),
        json!({"tier":"other","endsAtMs":"1234"}),
    ] {
        let lease = refresh.claim().await;
        assert!(lease.get("previous_quota").is_none());
        refresh
            .finish_observation(lease, json!({"subscription_plan":bad}))
            .await;
        let snapshot = inventory(OWNER.to_vec()).await.unwrap().unwrap();
        assert!(snapshot.get("subscription_plan").is_none());
    }
    refresh
        .finish_observation(refresh.claim().await, json!({"subscription_plan":plan}))
        .await;
    let snapshot = inventory(OWNER.to_vec()).await.unwrap().unwrap();
    assert_eq!(snapshot["subscription_plan"], plan);
    assert!(snapshot.get("subscription_quota").is_none());
    refresh.record(seat.clone()).await;
    let evidence: String = sqlx::query_scalar(
        "SELECT relay_hosted.text_claim_evidence(installation_id,connection_id,
            provider_revision,$2,now())::text FROM relay_hosted.source_grant_quota
         WHERE connection_id=$1",
    )
    .bind(source)
    .bind(MODEL)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(evidence, "provider_counter");
    seat["observedAtMs"] = json!(stamp + 1);
    seat["windows"][0]["remaining"] = json!(0);
    seat["windows"].as_array_mut().unwrap().push(json!({
        "unit":"basis_points","limit":10000,"remaining":2500,"periodSeconds":604800,
        "attribution":{"origin":"provider_counter","funding":"included","bucket":"weekly"}
    }));
    refresh
        .finish_observation(
            refresh.claim().await,
            json!({"subscription_plan":plan,"subscription_quota":seat}),
        )
        .await;
    let snapshot = inventory(OWNER.to_vec()).await.unwrap().unwrap();
    assert_eq!(snapshot["subscription_plan"], plan);
    assert_eq!(snapshot["subscription_quota"], seat);
    assert!(snapshot.get("provider_balance").is_none());
    assert!(inventory(reader.tag.to_vec()).await.unwrap().is_none());
    refresh.record(Value::Null).await;
    let job = refresh.claim().await;
    assert_eq!(job["previous_quota"], seat);
    refresh.finish(job, Value::Null).await;
    let snapshot = inventory(OWNER.to_vec()).await.unwrap().unwrap();
    assert!(snapshot.get("subscription_plan").is_none());
    let blocked: i64 = sqlx::query_scalar(
        "SELECT blocked_until_ms FROM relay_hosted.source_grant_quota WHERE connection_id=$1",
    )
    .bind(source)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(blocked, (stamp + 300_000) as i64);
    seat["observedAtMs"] = json!(stamp + 2);
    seat["windows"][0]["resetAtMs"] = Value::Null;
    refresh.record(seat.clone()).await;
    // Simulate a weekly-only update from a new reader using the lease's
    // previous daily block. Neither projection can move the deadline.
    for offset in [3, 4] {
        let job = refresh.claim().await;
        assert_eq!(job["previous_quota"], seat);
        seat["observedAtMs"] = json!(stamp + offset);
        seat["windows"][0]["retainedAtMs"] = json!(stamp + 2);
        seat["windows"][1]["remaining"] = json!(2600 + 100 * offset);
        refresh.finish(job, seat.clone()).await;
        let deadlines: (i64, i64, i64) = sqlx::query_as(
            "SELECT blocked_until_ms,(model_deadlines->''->>'blocked')::bigint,
                    (model_deadlines->''->>'positive')::bigint
             FROM relay_hosted.source_grant_quota WHERE connection_id=$1",
        )
        .bind(source)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let start = (stamp + 900_000) as i64;
        assert_eq!(deadlines, (start + 2, start + 2, start + offset as i64));
    }
    seat["observedAtMs"] = json!(stamp + 5);
    seat["windows"][0]
        .as_object_mut()
        .unwrap()
        .remove("retainedAtMs");
    seat["windows"][0]["remaining"] = json!(1000);
    refresh.record(seat).await;
    let clear: bool = sqlx::query_scalar(
        "SELECT blocked_until_ms IS NULL AND NOT (model_deadlines->'' ? 'blocked')
         FROM relay_hosted.source_grant_quota WHERE connection_id=$1",
    )
    .bind(source)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(clear);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn google_quota_scopes_survive_missing_reads_without_granting_wallet_credit() {
    let f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    for provider in [Provider::Antigravity, Provider::GoogleUltra] {
        let scoped = provider == Provider::Antigravity;
        let refresh = grant(&f, &provider.hosted_endpoint().unwrap()).await;
        let source = refresh.source;
        let stamp = zenith_relay_core::unix_time_ms() - 1000;
        let mut positive = json!({
            "observedAtMs":stamp, "windows":[{
                "model":scoped.then_some(MODEL), "unit":"basis_points",
                "limit":10000, "remaining":7550, "resetAtMs":stamp+300_000,
                "attribution":{"origin":"provider_counter","funding":"included"}
            }]
        });
        let mut invalid = positive.clone();
        invalid["windows"][0]["model"] = json!((!scoped).then_some(MODEL));
        refresh.record(invalid).await;
        let job = refresh.claim().await;
        assert!(job.get("previous_quota").is_none());
        refresh.finish(job, positive.clone()).await;
        for model in [MODEL, "unrelated"] {
            let origin: String = sqlx::query_scalar(
                "SELECT relay_hosted.text_claim_evidence(installation_id,connection_id,
                    provider_revision,$2,now())::text FROM relay_hosted.source_grant_quota
                 WHERE connection_id=$1",
            )
            .bind(source)
            .bind(model)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            assert_eq!(
                origin,
                if scoped && model != MODEL {
                    "grant"
                } else {
                    "provider_counter"
                }
            );
        }
        positive["observedAtMs"] = json!(stamp + 1);
        positive["windows"][0]["remaining"] = json!(0);
        positive["windows"][0]["attribution"]["confirmedExhaustion"] = json!(true);
        if scoped {
            positive["windows"][0]["periodSeconds"] = json!(18000);
            positive["windows"][0]["attribution"]["period"] = json!("rolling");
            positive["windows"][0]["attribution"]["bucket"] = json!("5h");
        }
        refresh.record(positive.clone()).await;
        let mut invalid = positive.clone();
        invalid["observedAtMs"] = json!(stamp + 2);
        invalid["windows"][0]["attribution"]["origin"] = json!("subscription_usage");
        refresh.record(invalid).await;
        refresh.record(Value::Null).await;
        let job = refresh.claim().await;
        assert_eq!(job["previous_quota"], positive);
        refresh.finish(job, Value::Null).await;
        let (all, model): (Option<i64>, Option<i64>) = sqlx::query_as(
            "SELECT blocked_until_ms,(model_deadlines->lower($2)->>'blocked')::bigint
             FROM relay_hosted.source_grant_quota WHERE connection_id=$1",
        )
        .bind(source)
        .bind(MODEL)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        let until = (stamp + 300_000) as i64;
        assert_eq!(all, (!scoped).then_some(until));
        assert_eq!(model, scoped.then_some(until));
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn partner_minute_is_shared_by_aliases_workers_and_restarts_at_locked_claim() {
    let mut f = Fixture::setup_at(SITE, false).await;
    owner_session(&f.admin).await;
    for provider in Provider::ALL {
        let limit: i32 = sqlx::query_scalar("SELECT relay_hosted.partner_minute_limit($1)")
            .bind(provider.hosted_endpoint().unwrap())
            .fetch_one(&f.admin)
            .await
            .unwrap();
        assert_eq!(
            limit as u32,
            BehaviorProfile::for_partner(provider).requests_per_minute
        );
    }
    const ENDPOINT: &str = "https://api.kimi.ai/coding/v1";
    const ALIAS: &str = "fixture-alias";
    let source = grant(&f, ENDPOINT).await.source;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (model, item) in [(MODEL, first), (ALIAS, second)] {
        text_fixture_store::stock_native(
            &f.admin,
            f.scope,
            (source, ENDPOINT, "responses"),
            item,
            model,
            (1000, 1000),
            ["0"; 3],
        )
        .await;
    }
    publish(&f.admin, second, 1, None).await;
    let held = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(held.quotes(&f.worker).await, [(first, 1, 0)]);
    assert!(!held.claim(&f, source, first, 2).await);
    let size = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i32>(
                "SELECT coalesce((SELECT cardinality(claims)
                 FROM relay_hosted.partner_claim_windows WHERE connection_id=$1),0)",
            )
            .bind(source)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(size(&f.admin).await, 0);
    assert!(held.claim(&f, source, first, 1).await);
    assert!(!held.claim(&f, source, first, 1).await);
    assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    assert_eq!(size(&f.admin).await, 1);
    // Fill all but one slot; exercise the boundary without a minute of sleep.
    sqlx::query(
        "UPDATE relay_hosted.partner_claim_windows SET claims=claims ||
            array_fill(clock_timestamp(),ARRAY[28]) WHERE connection_id=$1",
    )
    .bind(source)
    .execute(&f.admin)
    .await
    .unwrap();
    let worker = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve_model(&f, f.key, &f.bearer, ALIAS).await;
    let (left, right) = tokio::join!(
        a.claim_on(&f.worker, f.space, source, first, 1),
        b.claim_on(&worker, f.space, source, second, 1)
    );
    let (winner, loser, item) = match (left.as_str(), right.as_str()) {
        ("claimed", "busy") => (a, b, second),
        ("busy", "claimed") => (b, a, first),
        other => unreachable!("unexpected race: {other:?}"),
    };
    assert_eq!(winner.finish(&worker, "completed").await, "settled");
    // No physical permit is held now. Only the rolling minute can block.
    assert_eq!(
        loser.claim_on(&worker, f.space, source, item, 1).await,
        "busy"
    );
    assert_eq!(size(&f.admin).await, 30);
    worker.close().await;
    f.restart().await;
    let next = Held::reserve_model(&f, f.key, &f.bearer, ALIAS).await;
    assert_eq!(
        next.claim_on(&f.worker, f.space, source, second, 1).await,
        "busy"
    );
    sqlx::query(
        "UPDATE relay_hosted.partner_claim_windows SET claims[1]=clock_timestamp()-interval '60 seconds'
         WHERE connection_id=$1",
    )
    .bind(source)
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(next.claim(&f, source, second, 1).await);
    assert_eq!(next.finish(&f.worker, "completed").await, "settled");
    assert_eq!(size(&f.admin).await, 30);
    assert_eq!(f.sends(), (0, 0));
}
