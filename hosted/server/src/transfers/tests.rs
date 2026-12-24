use super::*;
use axum::body::Body;

const ORIGIN: &str = "https://relay.example.test";

fn request(body: &'static str) -> Request {
    Request::builder()
        .header(header::ORIGIN, ORIGIN)
        .header(header::AUTHORIZATION, format!("Bearer {}", "ab".repeat(32)))
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn web_upload_requires_one_bearer_and_exact_origin_without_cookies() {
    let id = Uuid::from_u128(1);
    let accepting = Semaphore::new(0);
    for name in [header::AUTHORIZATION, header::ORIGIN, header::COOKIE] {
        let mut req = request("test");
        req.headers_mut().append(name, "fixture".parse().unwrap());
        assert_eq!(
            web_upload(ORIGIN, &accepting, id, req, 4).await.err(),
            Some(UploadError::Denied)
        );
    }
    for (origin, id) in [("https://other.example.test", id), (ORIGIN, Uuid::nil())] {
        assert_eq!(
            web_upload(origin, &accepting, id, request("test"), 4)
                .await
                .err(),
            Some(UploadError::Denied)
        );
    }
}

#[tokio::test]
async fn web_upload_bounds_the_body_and_keeps_the_slot_until_the_caller_finishes() {
    let id = Uuid::from_u128(1);
    let accepting = Semaphore::new(1);
    let mut req = request("test");
    req.headers_mut().append(
        header::CONTENT_TYPE,
        "application/octet-stream".parse().unwrap(),
    );
    assert_eq!(
        web_upload(ORIGIN, &accepting, id, req, 4).await.err(),
        Some(UploadError::Invalid)
    );
    assert_eq!(
        web_upload(ORIGIN, &accepting, id, request("tests"), 4)
            .await
            .err(),
        Some(UploadError::Invalid)
    );
    let (_, slot) = web_upload(ORIGIN, &accepting, id, request("test"), 4)
        .await
        .unwrap();
    assert_eq!(
        web_upload(ORIGIN, &accepting, id, request("test"), 4)
            .await
            .err(),
        Some(UploadError::Busy)
    );
    drop(slot);
    assert_eq!(accepting.available_permits(), 1);
}
