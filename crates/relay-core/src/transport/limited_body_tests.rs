use super::{Error, collect_limited, collect_limited_into};
use futures_util::stream;
use reqwest::{Body, Response};
use std::io;

fn response(body: impl Into<Body>) -> Response {
    axum::http::Response::new(body).into()
}

fn streamed(parts: Vec<io::Result<&'static str>>) -> Response {
    response(Body::wrap_stream(stream::iter(parts)))
}

#[tokio::test]
async fn known_length_is_checked_before_appending_and_exact_size_is_accepted() {
    let mut output = b"prefix:".to_vec();
    let oversized = response("long");
    assert_eq!(oversized.content_length(), Some(4));
    assert!(matches!(
        collect_limited_into(oversized, 3, &mut output).await,
        Err(Error::UpstreamBodyTooLarge)
    ));
    assert_eq!(output, b"prefix:");

    collect_limited_into(response("yes"), 3, &mut output)
        .await
        .unwrap();
    assert_eq!(output, b"prefix:yes");
    assert!(collect_limited(response(""), 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn streamed_size_limit_counts_all_chunks_without_retaining_the_excess() {
    let mut output = Vec::new();
    let unknown_length = streamed(vec![Ok("ab"), Ok("cd")]);
    assert_eq!(unknown_length.content_length(), None);
    assert!(matches!(
        collect_limited_into(unknown_length, 3, &mut output).await,
        Err(Error::UpstreamBodyTooLarge)
    ));
    assert_eq!(output, b"ab");
    assert_eq!(
        collect_limited(streamed(vec![Ok("ab"), Ok("cd")]), 4)
            .await
            .unwrap(),
        b"abcd"
    );
}

#[tokio::test]
async fn interrupted_body_preserves_the_transport_error() {
    let mut output = Vec::new();
    let interrupted = streamed(vec![
        Ok("ab"),
        Err(io::Error::other("fixture body failure")),
    ]);
    assert!(matches!(
        collect_limited_into(interrupted, 3, &mut output).await,
        Err(Error::Upstream(_))
    ));
    assert_eq!(output, b"ab");
}
