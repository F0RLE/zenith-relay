use super::*;
use axum::{Router, body::Body, extract::Path, response::IntoResponse, routing::get};
use bytes::Bytes;
use flate2::{Compression, write::GzEncoder};
use std::{convert::Infallible, io::Write, net::SocketAddr};
use tokio::task::JoinHandle;

const LAST_MODIFIED: &str = "Mon, 07 Sep 2026 00:00:00 GMT";
const DOCUMENT: &str = r#"{"synthetic":true}"#;

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address, server)
}

#[tokio::test]
async fn downloads_revalidate_without_following_redirects_or_accepting_invalid_bodies() {
    async fn catalog(headers: header::HeaderMap) -> impl IntoResponse {
        assert_eq!(headers[header::ACCEPT_ENCODING], "gzip");
        if headers.get(header::IF_NONE_MATCH).is_some() {
            assert_eq!(headers[header::IF_NONE_MATCH], "\"v1\"");
            assert_eq!(headers[header::IF_MODIFIED_SINCE], LAST_MODIFIED);
            return (
                StatusCode::NOT_MODIFIED,
                [(header::ETAG, "\"v2\""), (header::CONTENT_ENCODING, "gzip")],
            )
                .into_response();
        }
        (
            [
                (header::ETAG, "\"v1\""),
                (header::LAST_MODIFIED, LAST_MODIFIED),
                (header::CONTENT_ENCODING, "GZip"),
            ],
            gzip(DOCUMENT.as_bytes()),
        )
            .into_response()
    }

    let app = Router::new()
        .route("/catalog", get(catalog))
        .route("/plain", get(|| async { DOCUMENT }))
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, "/catalog")],
                )
            }),
        )
        .route("/empty", get(|| async { StatusCode::NO_CONTENT }))
        .route("/invalid", get(|| async { "not JSON" }))
        .route(
            "/stream",
            get(|| async {
                (
                    [(header::CONTENT_ENCODING, "identity")],
                    Body::from_stream(futures_util::stream::iter(
                        [&b"{\"synthetic\":"[..], b"true}"]
                            .map(|chunk| Ok::<_, Infallible>(Bytes::from_static(chunk))),
                    )),
                )
            }),
        );
    let (address, server) = serve(app).await;
    let client = client().unwrap();
    let url = |path| format!("http://{address}/{path}");
    let request = conditional_get(&client, &url("catalog"), None, None);
    let (body, headers) = download(&client, request, 64).await.unwrap();
    assert_eq!(body, Some(serde_json::json!({"synthetic":true})));
    let (mut etag, mut last_modified) = (None, None);
    update_validators(&headers, &mut etag, &mut last_modified);
    let request = conditional_get(
        &client,
        &url("catalog"),
        etag.as_deref(),
        last_modified.as_deref(),
    );
    let (body, headers) = download(&client, request, 0).await.unwrap();
    assert!(body.is_none());
    update_validators(&headers, &mut etag, &mut last_modified);
    assert_eq!(etag.as_deref(), Some("\"v2\""));
    assert_eq!(last_modified.as_deref(), Some(LAST_MODIFIED));

    for (path, status) in [("empty", 204), ("redirect", 307)] {
        assert!(matches!(
            download(&client, client.get(url(path)), 32).await,
            Err(DownloadError::HttpStatus(actual)) if actual == status
        ));
    }
    assert!(matches!(
        download(&client, client.get(url("invalid")), 32).await,
        Err(DownloadError::Io(CatalogIoError::InvalidJson))
    ));
    for path in ["plain", "stream"] {
        let (body, _) = download(&client, client.get(url(path)), DOCUMENT.len())
            .await
            .unwrap();
        assert_eq!(body, Some(serde_json::json!({"synthetic":true})));
        assert!(matches!(
            download(&client, client.get(url(path)), DOCUMENT.len() - 1).await,
            Err(DownloadError::Io(CatalogIoError::TooLarge))
        ));
    }
    server.abort();
}

#[tokio::test]
async fn gzip_limits_wire_bytes_and_expansion_independently() {
    let document = serde_json::json!({"synthetic": "x".repeat(512)});
    let plain = serde_json::to_vec(&document).unwrap();
    let (first, second) = plain.split_at(plain.len() / 2);
    let wire = Bytes::from([gzip(first), gzip(second)].concat());
    let wire_len = wire.len();
    assert!(wire_len < plain.len() - 1);

    let app = Router::new().route(
        "/{kind}",
        get(move |Path(kind): Path<String>| {
            let wire = wire.clone();
            async move {
                let body = if kind == "stream" {
                    let split = wire.len() / 2;
                    let chunks =
                        [wire.slice(..split), wire.slice(split..)].map(Ok::<_, Infallible>);
                    Body::from_stream(futures_util::stream::iter(chunks))
                } else {
                    Body::from(wire)
                };
                ([(header::CONTENT_ENCODING, GZIP)], body)
            }
        }),
    );
    let (address, server) = serve(app).await;
    let client = client().unwrap();
    for path in ["fixed", "stream"] {
        let url = format!("http://{address}/{path}");
        let (body, _) = download(&client, client.get(&url), plain.len())
            .await
            .unwrap();
        assert_eq!(body.as_ref(), Some(&document));
        for limit in [wire_len - 1, plain.len() - 1] {
            assert!(matches!(
                download(&client, client.get(&url), limit).await,
                Err(DownloadError::Io(CatalogIoError::TooLarge))
            ));
        }
    }
    server.abort();
}

#[tokio::test]
async fn gzip_rejects_incomplete_corrupt_or_unsupported_bodies() {
    async fn catalog(Path(kind): Path<String>) -> impl IntoResponse {
        let mut bytes = gzip(DOCUMENT.as_bytes());
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::CONTENT_ENCODING,
            header::HeaderValue::from_static(GZIP),
        );
        match kind.as_str() {
            "truncated" => {
                bytes.pop().unwrap();
            }
            "crc" => {
                let footer = bytes.len() - 8;
                bytes[footer] ^= 1;
            }
            "trailing" => bytes.extend_from_slice(b"not a gzip member"),
            "unsupported" => {
                headers.insert(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static("br"),
                );
                bytes = DOCUMENT.as_bytes().to_vec();
            }
            "stacked" => {
                headers.append(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static("identity"),
                );
            }
            "invalid-json" => bytes = gzip(b"not JSON"),
            _ => unreachable!(),
        }
        (headers, bytes)
    }

    let (address, server) = serve(Router::new().route("/{kind}", get(catalog))).await;
    let client = client().unwrap();
    let url = |path| format!("http://{address}/{path}");
    for path in ["truncated", "crc", "trailing", "unsupported", "stacked"] {
        assert!(matches!(
            download(&client, client.get(url(path)), 64).await,
            Err(DownloadError::InvalidEncoding)
        ));
    }
    assert!(matches!(
        download(&client, client.get(url("invalid-json")), 64).await,
        Err(DownloadError::Io(CatalogIoError::InvalidJson))
    ));
    server.abort();
}
