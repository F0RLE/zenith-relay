use super::{
    text_stream_fixture::{StreamWriter, qualifier, qualify, response_event, usage},
    *,
};

const LABEL: &str = "synthetic-cache-prefix";
const TIED_OUTPUT_CAP: u32 = 100;

fn routes(f: &Fixture) -> (&Source, &Source, u32) {
    // The fixtures tie at 300 input bytes and 100 output tokens. The
    // cold order would choose the smaller item ID, so warm up the other one.
    if f.a.item < f.b.item {
        (&f.b, &f.a, 99)
    } else {
        (&f.a, &f.b, 101)
    }
}

async fn call(
    f: &Fixture,
    bearer: &str,
    label: Option<&str>,
    output_cap: u32,
    stream: bool,
) -> reqwest::Response {
    f.http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(bearer)
        .json(&json!({
            "model":MODEL,"input":"x".repeat(300),"max_output_tokens":output_cap,
            "prompt_cache_key":label,"stream":stream
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
}

async fn purchased(f: &Fixture, rid: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT a.item FROM relay_hosted.text_purchase_attempts a
         JOIN relay_hosted.text_requests r ON r.attempt_id=a.attempt_id WHERE r.id=$1",
    )
    .bind(rid)
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

async fn json_item(f: &Fixture, bearer: &str, label: Option<&str>, cap: u32) -> Uuid {
    let reply = call(f, bearer, label, cap, false).await;
    let rid = request_id(&reply);
    assert_eq!(reply.json::<Value>().await.unwrap()["status"], "completed");
    purchased(f, rid).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn prefers_the_last_completion_without_bypassing_key_scope_price_or_budget() {
    let f = Fixture::new().await;
    let (warm, cold, warm_cap) = routes(&f);
    let label = Some(LABEL);
    assert_eq!(json_item(&f, &f.bearer, label, warm_cap).await, warm.item);
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        warm.item
    );

    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(
        json_item(&f, &other_key, label, TIED_OUTPUT_CAP).await,
        cold.item
    );

    limit(&f.admin, warm.id, Some(0)).await;
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item
    );
    limit(&f.admin, warm.id, None).await;
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        cold.item
    );
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item,
        "successful fallback updated the hint"
    );
    assert_eq!(
        json_item(&f, &f.bearer, label, warm_cap).await,
        warm.item,
        "a cheaper eligible source still wins"
    );
    assert_eq!(warm.provider.sends.load(SeqCst), 3);
    assert_eq!(cold.provider.sends.load(SeqCst), 4);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn learns_completed_sse_but_not_failed_sse() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    let (warm, cold, warm_cap) = routes(&f);
    qualify(&f, &q, warm).await;
    qualify(&f, &q, cold).await;
    let label = Some(LABEL);

    let sse = async |state| {
        let supplier = StreamWriter::arm(warm, "text/event-stream");
        supplier.write(response_event("in_progress", 0, Value::Null));
        supplier.write(response_event(state, 1, usage(300, 0, 2)));
        drop(supplier);
        let reply = call(&f, &f.bearer, label, warm_cap, true).await;
        let rid = request_id(&reply);
        let stream = reply.text().await.unwrap();
        assert_eq!(purchased(&f, rid).await, warm.item);
        stream
    };
    assert!(sse("failed").await.contains("relay_upstream_failed"));
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        cold.item,
        "failed stream did not pin the first supplier"
    );
    assert_eq!(
        json_item(&f, &f.bearer, None, TIED_OUTPUT_CAP).await,
        warm.item
    );
    assert!(sse("completed").await.contains("response.completed"));
    assert_eq!(
        json_item(&f, &f.bearer, label, TIED_OUTPUT_CAP).await,
        warm.item,
        "completed stream replaced the prior JSON source"
    );
}
