use super::*;
use axum::http::Method;

#[tokio::test]
async fn desktop_routes_reject_duplicate_mixed_and_hop_by_hop_credentials() {
    let (upstream, state) = spawn_upstream().await;
    let (gateway, events) = spawn_gateway(&upstream.base_url, vec!["gpt-test"]).await;
    let client = reqwest::Client::new();
    let bearer = format!("Bearer {LOCAL_KEY}");
    for (method, path) in [
        (Method::POST, "/v1/responses"),
        (Method::POST, "/v1/responses/compact"),
        (Method::POST, "/v1/alpha/search"),
        (Method::POST, "/v1/images/generations"),
        (Method::POST, "/v1/images/edits"),
        (Method::POST, "/v1/messages/count_tokens"),
        (Method::GET, "/v1/models"),
        (Method::GET, "/v1/models?client_version=1.0.0"),
        (Method::GET, "/v1/models/gpt-test"),
        (Method::GET, "/v1beta/models"),
    ] {
        for (header, value) in [
            ("authorization", bearer.as_str()),
            ("x-api-key", LOCAL_KEY),
            ("x-goog-api-key", LOCAL_KEY),
            ("connection", "keep-alive, Authorization"),
        ] {
            let request = client
                .request(method.clone(), format!("{}{path}", gateway.base_url))
                .bearer_auth(LOCAL_KEY)
                .header(header, value);
            let request = if method == Method::POST {
                request.json(&json!({}))
            } else {
                request
            };
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} with {header}"
            );
        }
    }
    assert!(state.requests.lock().unwrap().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn desktop_websocket_rejects_duplicate_credentials_before_upgrade() {
    let (upstream, _) = spawn_upstream().await;
    let (gateway, _) = spawn_gateway(&upstream.base_url, vec!["gpt-test"]).await;
    let response = reqwest::Client::new()
        .get(format!("{}/v1/responses", gateway.base_url))
        .bearer_auth(LOCAL_KEY)
        .header(AUTHORIZATION, format!("Bearer {LOCAL_KEY}"))
        .upgrade()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
