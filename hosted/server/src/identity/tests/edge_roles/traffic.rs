use super::*;
use crate::{payments::reconcile_paid, vault::Purpose};
use std::collections::BTreeSet;

#[allow(dead_code)]
mod payment {
    use crate as zenith_relay_hosted;
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/payment_fixture.rs"
    ));
}

const MODEL: &str = "edge-text";
const CREDIT_A: i64 = 1_000_000;
const CREDIT_B: i64 = 2_000_000;
const CHARGE: i64 = 17; // Four input tokens at 3 microUSD plus one output at 5.

#[derive(Default)]
pub(super) struct Supplier {
    calls: AtomicUsize,
    entered: Notify,
    release: Notify,
}

pub(super) fn router(supplier: Arc<Supplier>) -> Router {
    Router::new()
        .route("/v1/responses", post(reply))
        .with_state(supplier)
}

async fn reply(
    State(s): State<Arc<Supplier>>,
    headers: HeaderMap,
    Json(v): Json<Value>,
) -> Json<Value> {
    assert!(headers["authorization"] == "Bearer fixture-text-only");
    assert!(!headers.contains_key(header::COOKIE) && !headers.contains_key("x-relay-csrf"));
    assert_eq!(v["model"], MODEL);
    assert_eq!(v["store"], false);
    let input = v["input"].as_str().unwrap();
    assert_eq!(input.len(), 4);
    s.calls.fetch_add(1, Ordering::SeqCst);
    if input == "hold" {
        s.entered.notify_one();
        s.release.notified().await;
    }
    Json(
        json!({"object":"response","id":"resp_fixture","model":MODEL,"status":"completed",
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}],
        "usage":{"input_tokens":4,"input_tokens_details":{"cached_tokens":0},"output_tokens":1,"total_tokens":5}}),
    )
}

pub(super) async fn publish(db: &PgPool, scope: Uuid, vault: &Vault, supplier: &str) {
    let source = Uuid::new_v4();
    let item = Uuid::new_v4();
    vault
        .put(source, Purpose::Provider, 0, b"fixture-text-only")
        .await
        .unwrap();
    text_store::stock(
        db,
        scope,
        (source, supplier),
        item,
        MODEL,
        (1000, 16),
        ["2", ".40", "3"],
    )
    .await;
    let offer = text_store::publish_at(db, item, 1, None, 1, None).await;
    // Reach the balance check on an eligible route. The previous fixture
    // bought cached input at 1 and sold it at .40, so it had no supply.
    let terms: (bool, bool, bool) = sqlx::query_as(
        "SELECT relay_hosted.text_terms_fit(sale,cost),
                relay_hosted.text_terms_fit(sale,cost || '{\"cached\":\"1\"}'::jsonb),
                EXISTS(SELECT FROM relay_hosted.text_offer_supply(o))
         FROM relay_hosted.text_offers o
         JOIN relay_hosted.text_purchase_rates p ON p.item=o.inventory_id AND p.revision=1
         CROSS JOIN LATERAL (SELECT relay_hosted.text_offer_terms(o) sale,
                                    relay_hosted.text_purchase_terms(p) cost) terms
         WHERE o.id=$1",
    )
    .bind(offer)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(terms, (true, false, true));
}

pub(super) async fn fund(boot: &PgPool, pay: &PgPool, a: Uuid, b: Uuid) {
    let shop = payment::Adapter::new(boot, "sandbox", payment::Adapter::signing_key()).await;
    for (space, invoice, credit) in [(a, "edge-a", CREDIT_A), (b, "edge-b", CREDIT_B)] {
        payment::invoice(boot, space, shop.binding, invoice, credit).await;
        reconcile_paid(pay, &shop, &shop.paid(invoice, invoice))
            .await
            .unwrap();
    }
}

fn submit(site: &Site, key: &Key, op: &str, text: &str) -> reqwest::RequestBuilder {
    site.client
        .post(format!("{}/v1/responses", site.url))
        .bearer_auth(&key.bearer)
        .header("idempotency-key", op)
        .json(&json!({"model":MODEL,"input":text,"max_output_tokens":1}))
}

fn request_id(r: &reqwest::Response) -> Uuid {
    r.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

async fn reserved(boot: &PgPool, key: Uuid) -> Uuid {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(id) = sqlx::query_scalar("SELECT id FROM relay_hosted.text_requests WHERE key_id=$1 AND execution='reserved'")
                .bind(key).fetch_optional(boot).await.unwrap() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("second request entered the dispatch queue")
}

async fn account_balance(site: &Site, user: &Cabinet, expected: i64) {
    let v = site.account(&user.session).await;
    assert_eq!(uuid(&v["workspace_id"]), user.space);
    assert_eq!(v["wallet"]["available_micro_usd"], expected.to_string());
    assert_eq!(v["wallet"]["reserved_micro_usd"], "0");
}

async fn reports(site: &Site, user: &Cabinet, other: &Cabinet, expected: &[Uuid]) {
    let period = user
        .mutation(site.post("usage/reports"))
        .json(&json!({"hours":24}));
    let id = uuid(&data(period).await["report_id"]);
    let path = format!("usage/reports/{id}/csv");
    let denied = other.read(site, &path).send().await.unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        denied.json::<Value>().await.unwrap()["error"]["code"],
        "report_not_found"
    );
    let csv = user.read(site, &path).send().await.unwrap();
    assert_eq!(csv.status(), StatusCode::OK);
    assert!(
        csv.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    let contents = csv.text().await.unwrap();
    let mut lines = contents.lines();
    assert!(lines.next().unwrap().starts_with("request_id,"));
    let mut ids = BTreeSet::new();
    for row in lines {
        let (id, _) = row.split_once(',').unwrap();
        assert!(ids.insert(id.trim_matches('"').parse::<Uuid>().unwrap()));
    }
    assert_eq!(ids, expected.iter().copied().collect());
    for &request in expected {
        let path = format!("usage/requests?id={request}");
        let mine = data(user.read(site, &path)).await;
        assert_eq!(uuid(&mine["items"][0]["request_id"]), request);
        assert_eq!(data(other.read(site, &path)).await["items"], json!([]));
    }
}

pub(super) async fn check(
    site: &Site,
    boot: &PgPool,
    supplier: &Supplier,
    a: &Cabinet,
    b: &Cabinet,
    personal: &Cabinet,
    owner_key: &Key,
) {
    let ak = a.key(site).await;
    let bk = b.key(site).await;
    a.assert_only_key(site, &ak).await;
    b.assert_only_key(site, &bk).await;
    expect(b.revoke(site, ak.id), 404).await;
    let models = || site.client.get(format!("{}/v1/models", site.url));
    expect(models().header(header::COOKIE, &personal.session), 401).await;
    expect(models().bearer_auth(&owner_key.bearer), 200).await;
    let denied = submit(site, owner_key, "no-personal-credit", "test")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::PAYMENT_REQUIRED);
    assert_eq!(
        denied.json::<Value>().await.unwrap()["error"]["code"],
        "relay_insufficient_balance"
    );
    assert_eq!(supplier.calls.load(Ordering::SeqCst), 0);
    let r = submit(site, &bk, "b-paid", "test").send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let b_id = request_id(&r);
    let repeat = submit(site, &bk, "b-paid", "test").send().await.unwrap();
    assert_eq!(repeat.status(), StatusCode::CONFLICT);
    assert_eq!(request_id(&repeat), b_id);
    let status = format!("requests/{b_id}/status");
    assert_eq!(
        data(site.get(&status).bearer_auth(&bk.bearer)).await["execution"],
        "completed"
    );
    for key in [&ak, owner_key] {
        expect(site.get(&status).bearer_auth(&key.bearer), 404).await;
    }

    let active = tokio::spawn(submit(site, &ak, "a-sent", "hold").send());
    tokio::time::timeout(Duration::from_secs(3), supplier.entered.notified())
        .await
        .expect("first request reached supplier");
    let duplicate = submit(site, &ak, "a-sent", "hold").send().await.unwrap();
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    let a_id = request_id(&duplicate);
    assert_eq!(
        duplicate.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_in_progress"
    );
    let queued = tokio::spawn(submit(site, &ak, "a-queued", "wait").send());
    let queued_id = reserved(boot, ak.id).await;
    assert_ne!(queued_id, a_id);
    expect(a.revoke(site, ak.id), 200).await;
    supplier.release.notify_one();
    let sent = active.await.unwrap().unwrap();
    assert_eq!(sent.status(), StatusCode::OK);
    assert_eq!(request_id(&sent), a_id);
    let unsent = queued.await.unwrap().unwrap();
    assert_eq!(unsent.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(request_id(&unsent), queued_id);
    assert_eq!(
        unsent.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    expect(submit(site, &ak, "a-sent", "hold"), 401).await;
    let unsent: (String, i64, i64) = sqlx::query_as(
        "SELECT r.basis,r.charged,(SELECT count(*) FROM relay_hosted.text_purchase_attempts p WHERE p.attempt_id=r.attempt_id)
         FROM relay_hosted.text_requests r WHERE r.id=$1"
    ).bind(queued_id).fetch_one(boot).await.unwrap();
    assert_eq!(unsent, ("not_sent".into(), 0, 0));
    assert_eq!(supplier.calls.load(Ordering::SeqCst), 2);
    payment::assert_wallet(boot, a.space, CREDIT_A - CHARGE, 5).await;
    payment::assert_wallet(boot, b.space, CREDIT_B - CHARGE, 3).await;
    account_balance(site, a, CREDIT_A - CHARGE).await;
    account_balance(site, b, CREDIT_B - CHARGE).await;
    account_balance(site, personal, 0).await;
    reports(site, a, b, &[a_id, queued_id]).await;
    reports(site, b, a, &[b_id]).await;
    reports(site, personal, b, &[]).await;
}
