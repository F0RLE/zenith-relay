use super::*;
use axum::http::StatusCode;

async fn missing_status(response: reqwest::Response) {
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response.headers()["x-should-retry"], "false");
    assert!(!response.headers().contains_key("x-request-id"));
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"error":{"type":"relay_error","code":"not_found","message":"not_found"}})
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn saturated_status_reads_leave_inference_authentication_available() {
    let f = Fixture::new().await;
    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.text_requests IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let status = |id: &str| {
        f.http
            .get(format!(
                "{}/api/hosted/v1/requests/{id}/status",
                f.server.url
            ))
            .bearer_auth(&f.bearer)
    };
    let models = || f.http.get(format!("{}/v1/models", f.server.url));
    let unknown = Uuid::new_v4().to_string();
    let first = tokio::spawn(status(&unknown).send());
    let second = tokio::spawn(status(&unknown).send());
    wait_for_workers(&f.admin, "key_text_status", Some("relation"), 0.0, 2).await;

    let gemini = |path: &str| {
        f.http
            .get(format!("{}/v1beta/cachedContents{path}", f.server.url))
            .header("x-goog-api-key", &f.bearer)
    };
    let openai_busy =
        json!({"error":{"type":"relay_error","code":"relay_capacity","message":"relay_capacity"}});
    let gemini_busy =
        json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"relay_capacity"}});
    for (request, expected) in [
        (
            models()
                .bearer_auth(&f.bearer)
                .header("x-forwarded-for", "192.0.2.10"),
            &openai_busy,
        ),
        (status(&unknown), &openai_busy),
        (gemini(""), &gemini_busy),
        (gemini(&format!("/{unknown}")), &gemini_busy),
    ] {
        let reader = request.send().await.unwrap();
        assert_eq!(reader.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(reader.headers()["retry-after"], "1");
        assert!(!reader.headers().contains_key("x-should-retry"));
        assert_eq!(&reader.json::<Value>().await.unwrap(), expected);
    }
    assert_eq!(
        models().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    missing_status(status("not-an-id").send().await.unwrap()).await;
    let generator = f
        .http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(generator.status(), StatusCode::BAD_REQUEST);
    assert!(!first.is_finished() && !second.is_finished());

    barrier.rollback().await.unwrap();
    for response in [first, second] {
        missing_status(response.await.unwrap().unwrap()).await;
    }
    let read_models = || models().bearer_auth(&f.bearer).send();
    assert_eq!(read_models().await.unwrap().status(), StatusCode::OK);
    f.worker.close().await;
    let unavailable = json!({"error":{"type":"relay_error","code":"relay_unavailable","message":"relay_unavailable"}});
    let gemini_unavailable =
        json!({"error":{"code":503,"status":"UNAVAILABLE","message":"relay_unavailable"}});
    for (request, expected) in [
        (models().bearer_auth(&f.bearer), &unavailable),
        (status(&unknown), &unavailable),
        (gemini(""), &gemini_unavailable),
        (gemini(&format!("/{unknown}")), &gemini_unavailable),
    ] {
        let reader = request.send().await.unwrap();
        assert_eq!(reader.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!reader.headers().contains_key("x-should-retry"));
        assert!(!reader.headers().contains_key("x-request-id"));
        assert_eq!(&reader.json::<Value>().await.unwrap(), expected);
    }
    assert_eq!(f.sends(), (0, 0));
}
