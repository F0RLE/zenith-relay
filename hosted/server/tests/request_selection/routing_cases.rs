use super::*;

mod route_heads;
mod supply_sets;

pub(super) async fn supplier_failures(f: &Fixture, item: Uuid) -> i16 {
    sqlx::query_scalar("SELECT failures FROM relay_hosted.text_supplier_incidents WHERE item=$1")
        .bind(item)
        .fetch_optional(&f.admin)
        .await
        .unwrap()
        .unwrap_or_default()
}

async fn report_failure(f: &Fixture, held: &Held, status: i32) {
    sqlx::query("SELECT relay_hosted.record_supplier_failure($1,$2,$3,$4)")
        .bind(held.offer)
        .bind(held.id)
        .bind(held.attempt)
        .bind(status)
        .execute(&f.worker)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn repeated_supplier_errors_cool_only_the_claimed_binding_until_one_new_trial() {
    let mut f = Fixture::new().await;
    let older = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    let pauses = [0, 0, 30, 60, 300, 900, 3600, 3600];
    for (index, expected) in pauses.into_iter().enumerate() {
        let held = Held::reserve(&f, f.key, &f.bearer).await;
        let stale = Held::reserve(&f, f.key, &f.bearer).await;
        assert_eq!(stale.quotes(&f.worker).await.len(), 2);
        report_failure(&f, &held, 503).await; // no claim
        assert!(held.claim(&f, f.b.id, f.b.item, 1).await);
        report_failure(&f, &held, 400).await;
        report_failure(&f, &held, 429).await;
        assert_eq!(supplier_failures(&f, f.b.item).await, index as i16);
        let status = [500, 502, 503, 504, 529][index % 5];
        report_failure(&f, &held, status).await;
        report_failure(&f, &held, status).await; // a duplicate for the same attempt
        let (count, delay): (i16, i32) = sqlx::query_as(
            "SELECT failures,ceil(extract(epoch FROM retry_at-clock_timestamp()))::integer
             FROM relay_hosted.text_supplier_incidents WHERE item=$1",
        )
        .bind(f.b.item)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(count, (index as i16 + 1).min(7));
        assert!((expected - 3..=expected).contains(&delay));
        // Late evidence settles the original attempt, not a recovery trial.
        held.finish(&f.worker, "completed").await;
        if expected > 0 {
            if index == 2 {
                f.restart().await;
                // An older, already closed request can still deliver billing
                // evidence. It cannot be the trial for a newer incident.
                assert!(
                    older
                        .capture(&f.worker, "completed", [Some(1000), Some(0), Some(100)])
                        .await
                );
                assert_eq!(supplier_failures(&f, f.b.item).await, 3);
            }
            assert!(stale.quotes(&f.worker).await.is_empty());
            assert!(!stale.claim(&f, f.b.id, f.b.item, 1).await);
            assert!(!stale.claim(&f, f.a.id, f.a.item, 1).await);
            // No automatic price increase from B to A just because B failed.
            sqlx::query("UPDATE relay_hosted.text_supplier_incidents SET retry_at=now()-interval '1 second' WHERE item=$1")
                .bind(f.b.item).execute(&f.admin).await.unwrap();
        }
        assert_eq!(stale.finish(&f.worker, "not_sent").await, "released");
    }
    let trial = Held::reserve(&f, f.key, &f.bearer).await;
    let other = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(trial.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(
        other
            .claim_on(&f.worker, f.space, f.b.id, f.b.item, 1)
            .await,
        "busy"
    );
    trial.finish(&f.worker, "completed").await;
    assert_eq!(supplier_failures(&f, f.b.item).await, 0);
    assert_eq!(other.quotes(&f.worker).await.len(), 2);
    other.finish(&f.worker, "not_sent").await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_supplier_pause_allows_cheaper_work_and_expires_without_a_probe() {
    let f = Fixture::new().await;
    for _ in 0..3 {
        let held = Held::reserve(&f, f.key, &f.bearer).await;
        assert!(held.claim(&f, f.a.id, f.a.item, 1).await);
        report_failure(&f, &held, 503).await;
        held.finish(&f.worker, "completed").await;
    }
    let next = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(next.quotes(&f.worker).await, [(f.b.item, 1, 1600)]);
    assert!(next.claim(&f, f.b.id, f.b.item, 1).await);
    next.finish(&f.worker, "completed").await;
    assert_eq!(supplier_failures(&f, f.a.item).await, 3);
    sqlx::query(
        "UPDATE relay_hosted.text_supplier_incidents SET retry_at=now()-interval '11 minutes' WHERE item=$1",
    )
    .bind(f.a.item)
    .execute(&f.admin)
    .await
    .unwrap();
    let trial = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(trial.quotes(&f.worker).await.len(), 2);
    assert!(trial.claim(&f, f.a.id, f.a.item, 1).await);
    report_failure(&f, &trial, 503).await;
    trial.finish(&f.worker, "completed").await;
    assert_eq!(supplier_failures(&f, f.a.item).await, 1);
    assert_eq!(f.sends(), (0, 0));
}

async fn shared_account(f: &Fixture) -> (Uuid, Uuid) {
    let alias = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        alias,
        OTHER_MODEL,
        1000,
        ["1", ".10", "2"],
    )
    .await;
    publish(&f.admin, alias, 1, None).await;
    let physical = Uuid::new_v4();
    sqlx::query(
        "WITH local AS (
            INSERT INTO relay_hosted.local_account_sources(installation_id,source_id,model,endpoint,capacity_key)
            SELECT c.installation_id,i.source_id,i.model,i.base_url,$3
            FROM relay_hosted.text_inventory i JOIN relay_hosted.service_control c ON c.qualification_scope_ref=i.scope_id
            WHERE i.id IN ($1,$2) RETURNING installation_id,source_id,model
         ) INSERT INTO relay_hosted.local_account_supply(item,installation_id,source_id,ready_until,initial_terms)
           SELECT i.id,l.installation_id,l.source_id,now()+interval '1 hour','{}'
           FROM local l JOIN relay_hosted.text_inventory i USING(source_id,model)"
    ).bind(f.a.item).bind(alias).bind(physical).execute(&f.admin).await.unwrap();
    (alias, physical)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn physical_account_queue_protects_the_last_slot_across_model_aliases() {
    let f = Fixture::new().await;
    let (alias, physical) = shared_account(&f).await;
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let second = Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL).await;
    assert!(!first.quotes(&f.worker).await.is_empty());
    assert!(!second.quotes(&f.worker).await.is_empty());
    let preceded = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT (relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->>'preceded')::boolean",
        )
        .bind(ORIGIN)
        .bind(second.id)
        .bind(second.attempt)
        .bind(second.key)
        .bind(SEAL)
        .fetch_one(&f.worker)
    };
    assert!(preceded().await.unwrap());
    assert_eq!(
        second.claim_on(&f.worker, f.space, f.b.id, alias, 1).await,
        "busy"
    );
    sqlx::query(
        "INSERT INTO relay_hosted.local_account_rotation(scope_id,capacity_key,routes,policy)
         VALUES($1,$2,$3,$4)",
    )
    .bind(f.scope)
    .bind(physical)
    .bind(json!({(MODEL):f.a.id,(OTHER_MODEL):f.b.id}))
    .bind(json!({"mode":"automatic","slots":2,"priority":0,"weight":1,"windows":{},"limits":{}}))
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(!preceded().await.unwrap());
    assert!(second.claim(&f, f.b.id, alias, 1).await);
    assert!(first.claim(&f, f.a.id, f.a.item, 1).await);
    for hold in [first, second] {
        assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn physical_account_permit_spans_models_and_workers_until_settlement() {
    let f = Fixture::new().await;
    let (alias, physical) = shared_account(&f).await;
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let second = Held::reserve_model(&f, f.key, &f.bearer, OTHER_MODEL).await;
    let mut worker = f.worker.begin().await.unwrap();
    assert_eq!(
        first
            .claim_on(&mut *worker, f.space, f.a.id, f.a.item, 1)
            .await,
        "claimed"
    );
    let claim = second.claim_on(&f.worker, f.space, f.b.id, alias, 1);
    tokio::pin!(claim);
    assert!(
        tokio::time::timeout(Duration::from_millis(40), &mut claim)
            .await
            .is_err()
    );
    worker.commit().await.unwrap();
    assert_eq!(claim.await, "busy");
    report_failure(&f, &first, 503).await;
    assert_eq!(supplier_failures(&f, f.a.item).await, 0);
    let occupancy = || {
        sqlx::query_as::<_, (bool, Option<i32>)>(
            "SELECT (p->>'busy')::boolean,(p->'account'->>'occupied')::integer
             FROM jsonb_array_elements(relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->'items') p
             WHERE (p->>'item')::uuid=$6",
        )
        .bind(ORIGIN)
        .bind(second.id)
        .bind(second.attempt)
        .bind(second.key)
        .bind(SEAL)
        .bind(alias)
        .fetch_one(&f.worker)
    };
    // No policy: the same physical resource defaults to a single slot.
    assert_eq!(occupancy().await.unwrap(), (true, None));
    // The second slot is now free but the other model is still working. The
    // quote must count it, then drop the hint on the next read after settlement.
    sqlx::query(
        "INSERT INTO relay_hosted.local_account_rotation(scope_id,capacity_key,routes,policy)
         VALUES($1,$2,$3,$4)",
    )
    .bind(f.scope)
    .bind(physical)
    .bind(json!({(MODEL):f.a.id,(OTHER_MODEL):f.b.id}))
    .bind(json!({"mode":"automatic","slots":2,"priority":0,"weight":1,"windows":{},"limits":{}}))
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(occupancy().await.unwrap(), (false, Some(1)));
    let slots = |limit: i32| {
        sqlx::query(
            "UPDATE relay_hosted.local_account_rotation
             SET policy=jsonb_set(policy,'{slots}',to_jsonb($2::integer)) WHERE capacity_key=$1",
        )
        .bind(physical)
        .bind(limit)
        .execute(&f.admin)
    };
    slots(1).await.unwrap();
    assert_eq!(occupancy().await.unwrap(), (true, Some(0)));
    assert_eq!(
        second.claim_on(&f.worker, f.space, f.b.id, alias, 1).await,
        "busy"
    );
    slots(2).await.unwrap();
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    assert_eq!(occupancy().await.unwrap(), (false, Some(0)));
    slots(1).await.unwrap();
    assert!(second.claim(&f, f.b.id, alias, 1).await);
    second.finish(&f.worker, "completed").await;
    assert_eq!(f.sends(), (0, 0));
}

pub(super) async fn seed_account_binding(f: &Fixture) {
    sqlx::query(
        "WITH local AS (
            INSERT INTO relay_hosted.local_account_sources(installation_id,source_id,model,endpoint)
            SELECT c.installation_id,i.source_id,i.model,i.base_url
            FROM relay_hosted.text_inventory i JOIN relay_hosted.service_control c ON c.qualification_scope_ref=i.scope_id
            WHERE i.id=$1 RETURNING installation_id,source_id
         ) INSERT INTO relay_hosted.local_account_supply(item,installation_id,source_id,ready_until,initial_terms)
           SELECT $1,installation_id,source_id,now()+interval '1 hour','{}' FROM local",
    ).bind(f.a.item).execute(&f.admin).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn mixed_subscription_quote_projects_funding_without_disclosing_vault_identity() {
    let f = Fixture::new().await;
    // A zero purchase price alone must not turn a static source into an account.
    sqlx::query(
        "WITH rates AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            SELECT id,2,0,0,0 FROM relay_hosted.text_inventory WHERE id IN ($1,$2) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM rates WHERE id=item",
    ).bind(f.a.item).bind(f.b.item).execute(&f.admin).await.unwrap();
    let projection = async |hold: &Held| {
        sqlx::query_as::<_, (Uuid, bool, bool)>(
            "SELECT (p->>'item')::uuid,(p->>'included_grant')::boolean,p ? 'capacity_tag'
             FROM jsonb_array_elements(relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->'items') p",
        ).bind(&f.origin).bind(hold.id).bind(hold.attempt).bind(hold.key).bind(SEAL)
            .fetch_all(&f.worker).await.unwrap()
    };
    let api = Held::reserve(&f, f.key, &f.bearer).await;
    let initial = projection(&api).await;
    assert_eq!(initial.len(), 2);
    assert!(
        initial
            .iter()
            .all(|(_, included, private)| !included && !private)
    );
    assert_eq!(api.finish(&f.worker, "not_sent").await, "released");
    seed_account_binding(&f).await;
    sqlx::query(
        "INSERT INTO relay_hosted.source_grant_capacity
            (installation_id,connection_id,capacity_tag,included)
         SELECT installation_id,connection_id,decode(repeat('72',32),'hex'),true
         FROM relay_hosted.connection_secret_slots WHERE connection_id=$1 AND purpose='provider'",
    )
    .bind(f.b.id)
    .execute(&f.admin)
    .await
    .unwrap();
    let mixed = Held::reserve(&f, f.key, &f.bearer).await;
    let both = projection(&mixed).await;
    assert_eq!(both.len(), 2);
    assert!(both.contains(&(f.a.item, false, false)));
    assert!(both.contains(&(f.b.item, true, false)));
    sqlx::query("DELETE FROM relay_hosted.source_grant_capacity WHERE connection_id=$1")
        .bind(f.b.id)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(projection(&mixed).await, [(f.a.item, false, false)]);
    assert!(!mixed.claim(&f, f.b.id, f.b.item, 2).await);
    assert_eq!(mixed.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn automatic_account_boundary_is_pinned_and_rechecked_across_workers() {
    let f = Fixture::new().await;
    // The two synthetic suppliers share an offer. B is cheaper; A becomes
    // account-backed after the first worker has already received B's quote.
    let before = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(before.quotes(&f.worker).await.len(), 2);
    let mut other = f.worker.acquire().await.unwrap();
    seed_account_binding(&f).await;
    assert_eq!(
        before
            .claim_on(&mut *other, f.space, f.b.id, f.b.item, 1)
            .await,
        "denied"
    );
    assert_eq!(before.finish(&f.worker, "not_sent").await, "released");

    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(active.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(active.claim(&f, f.a.id, f.a.item, 1).await);
    let pending = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(pending.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert_eq!(
        pending
            .claim_on(&mut *other, f.space, f.a.id, f.a.item, 1)
            .await,
        "busy"
    );
    assert_eq!(
        pending
            .claim_on(&mut *other, f.space, f.b.id, f.b.item, 1)
            .await,
        "denied"
    );
    active.finish(&f.worker, "completed").await;
    sqlx::query("UPDATE relay_hosted.local_account_supply SET ready_until='-infinity'")
        .execute(&f.admin)
        .await
        .unwrap();
    let expired = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(expired.quotes(&f.worker).await.is_empty());
    assert!(pending.quotes(&f.worker).await.is_empty());
    sqlx::query("UPDATE relay_hosted.local_account_supply SET configured=false")
        .execute(&f.admin)
        .await
        .unwrap();
    for held in [pending, expired] {
        assert_eq!(
            held.claim_on(&mut *other, f.space, f.b.id, f.b.item, 1)
                .await,
            "denied"
        );
        assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
    }
    let next = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(next.quotes(&f.worker).await, [(f.b.item, 1, 1600)]);
    assert!(next.claim(&f, f.b.id, f.b.item, 1).await);
    next.finish(&f.worker, "completed").await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn hosted_request_limits_allow_large_inputs_and_reject_before_a_hold() {
    use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

    let input_limit = 256 * 1024;
    let f = Fixture::setup_with_input_bound(ORIGIN, false, input_limit).await;
    let catalog: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        catalog["data"],
        json!([published_text_model(MODEL, input_limit)])
    );
    let input_bytes = 96 * 1024;
    let accepted = f
        .submit("large-input", input_bytes, 256)
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), 200);
    let rid = request_id(&accepted);
    let account = sqlx::query_as::<_, (i32, i32, String)>(
        "SELECT input_bound,output_bound,execution::text FROM relay_hosted.text_requests WHERE id=$1",
    ).bind(rid).fetch_one(&f.admin).await.unwrap();
    assert_eq!(account, (input_bytes as i32, 256, "completed".into()));
    let sends = f.sends();
    assert_eq!(sends.0 + sends.1, 1);

    let prefix = format!(r#"{{"model":"{MODEL}","input":""#);
    let suffix = r#"","max_output_tokens":256}"#;
    let grows_on_normalization = format!(
        "{prefix}{}{suffix}",
        "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
    );
    for (call, status, code) in [
        (
            f.submit("route-input-limit", input_limit as usize + 1, 256),
            403,
            "relay_model_unavailable",
        ),
        (
            f.submit("model-output-limit", 100, 1001),
            403,
            "relay_model_unavailable",
        ),
        (
            f.submit("raw-json-limit", HOSTED_TEXT_BODY_BYTES, 256),
            413,
            "relay_request_too_large",
        ),
        (
            f.http
                .post(format!("{}/v1/responses", f.server.url))
                .bearer_auth(&f.bearer)
                .header("content-type", "application/json")
                .header("idempotency-key", "normalized-json-limit")
                .body(grows_on_normalization),
            413,
            "relay_request_too_large",
        ),
    ] {
        let case = call.try_clone().unwrap().build().unwrap().headers()["idempotency-key"]
            .to_str()
            .unwrap()
            .to_owned();
        let reply = call.send().await.unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(reply.status(), status, "{case}");
        assert!(!reply.headers().contains_key("x-request-id"));
        assert_eq!(reply.json::<Value>().await.unwrap()["error"]["code"], code);
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(f.sends(), sends);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn transient_feedback_never_buys_a_premium_replays_or_changes_the_sale_price() {
    let mut f = Fixture::new().await;
    // B is cheaper for this shape. A 503 after claim is not permission to resend.
    f.b.provider.unavailable_once.store(true, SeqCst);
    let submit = || f.submit("supplier-busy", 1000, 100).send();
    let failed = submit().await.unwrap();
    assert_eq!(failed.status(), 503);
    let id = request_id(&failed);
    assert_eq!(
        failed.json::<Value>().await.unwrap()["error"]["code"],
        "relay_outcome_pending"
    );
    let duplicate = submit().await.unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), id);
    assert_eq!(f.sends(), (0, 1));
    assert_eq!(supplier_failures(&f, f.b.item).await, 1);
    assert_eq!(supplier_failures(&f, f.a.item).await, 0);

    // An uncertain send still owns its physical slot in PostgreSQL. Supply
    // late terminal evidence so capacity alone cannot explain the next pick.
    let (offer, attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT offer_id,attempt_id FROM relay_hosted.text_requests WHERE id=$1
         AND execution='uncertain' AND closed_at IS NULL",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let late = partial_text::Attempt {
        offer,
        request: id,
        id: attempt,
    };
    assert!(
        late.capture(&f.worker, "completed", [Some(1000), Some(0), Some(100)])
            .await
    );
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    verify_receipt(&f.admin, id, f.b.item, 3500, 1600, "1600").await;
    let state: String =
        sqlx::query_scalar("SELECT relay_hosted.text_source_state($1,$2,1600,clock_timestamp())")
            .bind(f.b.id)
            .bind(MODEL)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(state, "ready");

    f.verify_purchase(
        f.submit("next-on-b", 1000, 100).send().await.unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (0, 2));
    assert_eq!(supplier_failures(&f, f.b.item).await, 0);

    // The successful new request cleared the incident for all workers.
    f.restart().await;
    f.verify_purchase(
        f.submit("fresh-on-b", 1000, 100).send().await.unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (0, 3));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn automatic_selects_by_whole_request_then_respects_capacity_caps_and_cooldowns() {
    let f = Fixture::new().await;
    assert!(f.listed().await);
    f.verify_purchase(
        f.submit("input-heavy", 1000, 100).send().await.unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    f.verify_purchase(
        f.submit("output-heavy", 100, 1000).send().await.unwrap(),
        f.a.item,
        5300,
        3200,
        "3200",
    )
    .await;
    assert_eq!(f.sends(), (1, 1));

    // Fill B's cap after its quote was selected, but before the physical permit.
    let mut cap = f.admin.begin().await.unwrap();
    lock_source(&mut *cap, f.b.id).await;
    let request = tokio::spawn(f.submit("cap-race", 1000, 100).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;
    limit(&mut *cap, f.b.id, Some(0)).await;
    cap.commit().await.unwrap();
    f.verify_purchase(
        request.await.unwrap().unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    f.verify_purchase(
        f.submit("skip-capped", 1000, 100).send().await.unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    limit(&f.admin, f.a.id, Some(0)).await;
    let unavailable = f.submit("no-headroom", 1000, 100).send().await.unwrap();
    let released = request_id(&unavailable);
    assert_eq!(unavailable.status(), 503);
    assert_eq!(
        unavailable.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    assert_eq!(f.sends(), (3, 1));
    let state: (String, i64, i64) = sqlx::query_as(
        "SELECT r.basis,r.charged,w.reserved_micro_usd FROM relay_hosted.text_requests r
         JOIN relay_hosted.wallets w USING(workspace_id) WHERE r.id=$1",
    )
    .bind(released)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(state, ("not_sent".into(), 0, 0));
    assert!(f.listed().await);

    limit(&f.admin, f.a.id, None).await;
    limit(&f.admin, f.b.id, None).await;
    f.b.provider.retry_after.store(8 * 24 * 3600, SeqCst);
    let limited = f
        .submit("limited-after-send", 1000, 100)
        .send()
        .await
        .unwrap();
    let limited_id = request_id(&limited);
    assert_eq!(limited.status(), 503);
    assert_eq!(
        limited.json::<Value>().await.unwrap()["error"]["code"],
        "relay_outcome_pending"
    );
    let wait: (Uuid, String, bool) = sqlx::query_as(
        "SELECT source_id,model,not_before>clock_timestamp()+interval '7 days 23 hours' FROM relay_hosted.text_route_waits",
    ).fetch_one(&f.admin).await.unwrap();
    assert_eq!(wait, (f.b.id, MODEL.into(), true));
    assert_eq!(f.sends(), (3, 2), "a 429 is not a retry grant");
    assert_eq!(supplier_failures(&f, f.b.item).await, 0);
    let duplicate = f
        .submit("limited-after-send", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), limited_id);
    f.verify_purchase(
        f.submit("next-operation", 1000, 100).send().await.unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    assert_eq!(f.sends(), (4, 2));

    f.a.provider.retry_after.store(u64::MAX, SeqCst);
    let too_far = f
        .submit("unrepresentable-wait", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(too_far.status(), 503);
    let indefinite: bool = sqlx::query_scalar(
        "SELECT not_before='infinity'::timestamptz FROM relay_hosted.text_route_waits WHERE source_id=$1",
    ).bind(f.a.id).fetch_one(&f.admin).await.unwrap();
    assert!(indefinite, "an unrepresentable wait must remain blocked");
    let all_waiting = f.submit("all-cooling", 1000, 100).send().await.unwrap();
    assert_eq!(all_waiting.status(), 503);
    assert_eq!(
        all_waiting.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    assert_eq!(f.sends(), (5, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn superseded_quotes_new_supply_and_revocation_cannot_widen_a_hold() {
    let f = Fixture::new().await;
    let incompatible = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        incompatible,
        MODEL,
        99,
        ["0", "0", "0"],
    )
    .await;
    let review: Value = sqlx::query_scalar(
        "SELECT relay_hosted.text_price_inputs(i,false) FROM relay_hosted.text_inventory i WHERE i.id=$1",
    ).bind(f.a.item).fetch_one(&f.admin).await.unwrap();
    let rows = review.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|p| p["item"] == json!(f.b.item)));

    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!((hold.offer, hold.amount), (f.offer, 3500));
    let mut quotes = hold.quotes(&f.worker).await;
    quotes.sort_unstable_by_key(|row| row.2);
    assert_eq!(quotes, [(f.b.item, 1, 1600), (f.a.item, 1, 2300)]);
    assert!(!hold.claim(&f, f.b.id, incompatible, 1).await);
    sqlx::query(
        "WITH next AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,2,.25,6) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM next WHERE id=item",
    ).bind(f.b.item).execute(&f.admin).await.unwrap();
    assert!(!hold.claim(&f, f.b.id, f.b.item, 1).await, "stale quote");
    let new = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        new,
        MODEL,
        1000,
        ["1.10", ".25", "5"],
    )
    .await;
    assert_eq!(hold.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(!hold.claim(&f, f.b.id, new, 1).await, "unpinned inventory");
    let latest_offer = publish(&f.admin, f.a.item, 2, Some("2")).await;
    assert!(hold.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(
        !hold.claim(&f, f.a.id, f.a.item, 1).await,
        "claim acknowledgement cannot be recovered as a permit"
    );
    assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, hold.id, f.a.item, 3500, 2300, "2300").await;

    let (key, raw) = issue(&f.admin, f.scope, f.space).await;
    let revoked = Held::reserve(&f, key, &raw).await;
    assert_eq!(revoked.offer, latest_offer);
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=now() WHERE id=$1")
        .bind(key)
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(revoked.quotes(&f.worker).await.is_empty());
    assert!(!revoked.claim(&f, f.b.id, new, 1).await);
    assert_eq!(revoked.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends(), (0, 0));

    assert_eq!(
        f.vault.revoke(f.a.id, Purpose::Provider, 1).await.unwrap(),
        2
    );
    assert!(
        f.listed().await,
        "one lost credential does not withdraw the offer when a compatible supplier remains"
    );
    f.verify_purchase(
        f.submit("after-anchor-loss", 1000, 100)
            .send()
            .await
            .unwrap(),
        new,
        2500,
        1600,
        "1600",
    )
    .await;
    f.b.provider.exceed_bound.store(true, SeqCst);
    f.verify_purchase(
        f.submit("bound-breach", 1000, 100).send().await.unwrap(),
        new,
        2500,
        1600,
        "1605",
    )
    .await;
    assert_eq!(f.sends(), (0, 2));
    let fences: Vec<Uuid> = sqlx::query_scalar("SELECT item FROM relay_hosted.text_route_fences")
        .fetch_all(&f.admin)
        .await
        .unwrap();
    assert_eq!(fences, [new]);
    assert!(!f.listed().await);
    assert_eq!(
        f.submit("no-qualified-supplier", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (0, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn capacity_lost_between_quote_and_claim_can_wait_for_the_same_source() {
    let f = Fixture::new().await;
    limit(&f.admin, f.a.id, Some(0)).await;
    let occupying = Held::reserve(&f, f.key, &f.bearer).await;
    let mut permit = f.admin.begin().await.unwrap();
    lock_source(&mut *permit, f.b.id).await;
    let request = tokio::spawn(f.submit("capacity-race", 1000, 100).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;

    // A different database connection claims the slot after the HTTP worker selected it.
    assert_eq!(
        occupying
            .claim_on(&mut *permit, f.space, f.b.id, f.b.item, 1)
            .await,
        "claimed"
    );
    let since: f64 =
        sqlx::query_scalar("SELECT extract(epoch FROM clock_timestamp())::double precision")
            .fetch_one(&mut *permit)
            .await
            .unwrap();
    permit.commit().await.unwrap();
    wait_for_worker(&f.admin, "request_text_candidates", None, since).await;
    assert_eq!(f.sends(), (0, 0));

    assert_eq!(occupying.finish(&f.worker, "completed").await, "settled");
    f.verify_purchase(
        request.await.unwrap().unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (0, 1));
}
