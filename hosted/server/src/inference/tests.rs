use super::{
    BODY_TOO_LARGE, HOSTED_TEXT_BODY_BYTES, INVALID_BODY, Key, bearer, err, json_content_type,
    read_request_body,
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode, header},
};
use serde_json::json;
use zenith_relay_core::gateway::hosted::response_usage;

#[tokio::test]
async fn hosted_request_body_limit_applies_to_chunked_uploads() {
    let bytes = Bytes::from(vec![b'x'; 1024 * 1024]);
    for (extra, expected) in [
        (false, Ok(HOSTED_TEXT_BODY_BYTES)),
        (true, Err(BODY_TOO_LARGE)),
    ] {
        let mut chunks = vec![bytes.clone(); HOSTED_TEXT_BODY_BYTES / bytes.len()];
        if extra {
            chunks.push(Bytes::from_static(b"x"));
        }
        let body = Body::from_stream(tokio_stream::iter(
            chunks.into_iter().map(Ok::<_, std::io::Error>),
        ));
        assert_eq!(
            read_request_body(body, HOSTED_TEXT_BODY_BYTES)
                .await
                .map(|bytes| bytes.len()),
            expected
        );
    }
    assert_eq!(
        read_request_body(Body::from("x"), 0).await,
        Err(INVALID_BODY)
    );
}

#[test]
fn inference_matches_header_tokens_case_insensitively_but_requires_single_headers() {
    let mut headers = HeaderMap::new();
    assert_eq!(bearer(&headers), None);
    assert!(!json_content_type(&headers));
    headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer "));
    assert_eq!(bearer(&headers), None);
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("bEaReR  rlk_fixture"),
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("Application/JSON ; charset=utf-8"),
    );
    assert_eq!(bearer(&headers), Some("rlk_fixture"));
    assert!(json_content_type(&headers));
    headers.append(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer second"),
    );
    headers.append(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    assert_eq!(bearer(&headers), None);
    assert!(!json_content_type(&headers));
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Basic rlk_fixture"),
    );
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    assert_eq!(bearer(&headers), None);
    assert!(!json_content_type(&headers));
}

#[test]
fn inference_unauthorized_responses_advertise_bearer_without_a_logical_id() {
    let response = err(401, "relay_invalid_key", None);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    assert!(!response.headers().contains_key("x-request-id"));
}

#[test]
fn http_operation_distinguishes_absent_invalid_and_key_scoped_values() {
    let fixture =
        |digit: &str| Key::parse(&format!("rlk_{:032x}.{}", 1, digit.repeat(64))).unwrap();
    let key = fixture("a");
    let mut headers = HeaderMap::new();
    assert!(matches!(key.http_operation(&headers), Ok(None)));
    for value in ["", "two words", &"x".repeat(129)] {
        headers.insert("idempotency-key", HeaderValue::from_str(value).unwrap());
        assert!(key.http_operation(&headers).is_err());
    }
    headers.insert("idempotency-key", HeaderValue::from_static("operation-1"));
    let op = key.http_operation(&headers).unwrap().unwrap();
    assert_eq!(op.as_ref(), key.operation("operation-1").as_ref());
    let other = fixture("b").http_operation(&headers).unwrap().unwrap();
    assert_ne!(op.as_ref(), other.as_ref());
    headers.append("idempotency-key", HeaderValue::from_static("operation-1"));
    assert!(key.http_operation(&headers).is_err());
}

#[test]
fn unknown_usage_is_not_free_and_cached_tokens_are_a_subset() {
    let evidence = |reply: &serde_json::Value| response_usage(reply).billable();
    assert_eq!(evidence(&json!({})), [None; 3]);
    assert_eq!(
        evidence(&json!({"usage":{"input_tokens":0}})),
        [Some(0), None, None]
    );
    assert_eq!(
        evidence(
            &json!({"usage":{"input_tokens":8,"input_tokens_details":{"cached_tokens":4},
        "output_tokens":2,"total_tokens":10}})
        ),
        [Some(8), Some(4), Some(2)]
    );
    for usage in [
        json!({"input_tokens":1,"input_tokens_details":{"cached_tokens":2}}),
        json!({"input_tokens":8,"output_tokens":2,"total_tokens":9}),
    ] {
        assert_eq!(evidence(&json!({"usage":usage})), [None; 3]);
    }
}
