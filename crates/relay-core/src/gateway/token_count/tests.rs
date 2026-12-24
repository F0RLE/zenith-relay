use super::*;
use axum::http::HeaderValue;

#[tokio::test]
async fn counting_timeouts_are_not_generation_or_input_failures() {
    for status in [408, 500, 504] {
        let upstream = Response::builder()
            .status(status)
            .body(reqwest::Body::from(
                r#"{"error":{"type":"timeout_error","message":"private-input"}}"#,
            ))
            .unwrap();
        let reply = response(upstream.into(), WireApi::Messages).await;
        assert_eq!(reply.status(), status);
        let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["error"]["message"],
            "Provider: Token counting timed out."
        );
        assert!(!body.to_string().contains("private-input"));
    }
}

#[tokio::test]
async fn token_count_names_the_limit_without_echoing_the_providers_message() {
    let upstream = Response::builder()
        .status(429)
        .body(reqwest::Body::from(
            r#"{"error":{"type":"rate_limit_error","message":"private-input","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
        ))
        .unwrap();
    let response = response(upstream.into(), WireApi::Messages).await;
    let reply =
        super::super::protocol_http::native_error_response(WireApi::Messages, response).await;
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.headers()["x-should-retry"], "false");
    let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        body["error"]["details"]["error_code"],
        "enforced_spend_limit_reached"
    );
    assert!(!body.to_string().contains("private-input"));
}

#[tokio::test]
async fn token_count_distinguishes_a_payment_refusal_from_a_quota_limit() {
    for (code, expected_status, expected_code) in [
        (Value::Null, 429, "insufficient_quota"),
        (
            Value::from("credit_balance_exhausted"),
            402,
            "insufficient_balance",
        ),
    ] {
        let body = serde_json::json!({"error":{"type":"insufficient_quota","code":code}});
        let upstream = Response::builder()
            .status(429)
            .body(reqwest::Body::from(body.to_string()))
            .unwrap();
        let reply = response(upstream.into(), WireApi::Messages).await;
        assert_eq!(reply.status(), expected_status);
        let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], expected_code);
    }
}

#[tokio::test]
async fn token_count_error_retry_headers_keep_the_shared_response_boundary() {
    for protocol in [WireApi::Messages, WireApi::Gemini] {
        for scenario in 0..4 {
            let mut upstream = Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header(RETRY_AFTER, "12")
                .header("set-cookie", "synthetic=session")
                .header("x-private", "synthetic-private")
                .body(reqwest::Body::from("synthetic private provider body"))
                .unwrap();
            match scenario {
                1 => {
                    upstream
                        .headers_mut()
                        .append(RETRY_AFTER, HeaderValue::from_static("120"));
                }
                2 => {
                    upstream
                        .headers_mut()
                        .append("connection", HeaderValue::from_static("keep-alive"));
                    upstream.headers_mut().append(
                        "connection",
                        HeaderValue::from_bytes(b"Retry-After,\x80").unwrap(),
                    );
                }
                3 => {
                    upstream
                        .headers_mut()
                        .insert("connection", HeaderValue::from_static("keep-alive"));
                }
                _ => {}
            }
            let response = response(upstream.into(), protocol).await;
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
            assert_eq!(
                response.headers().contains_key(RETRY_AFTER),
                matches!(scenario, 0 | 3)
            );
            for name in ["connection", "set-cookie", "x-private"] {
                assert!(
                    !response.headers().contains_key(name),
                    "{name} crossed the error boundary"
                );
            }
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert!(
                !String::from_utf8(body.to_vec())
                    .unwrap()
                    .contains("synthetic private")
            );
        }
    }
}
