use super::*;
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Response, StatusCode},
    routing::get,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const DOWNLOAD_BYTES: u64 = 128 * 1024;

async fn download(
    proxy: &ProxyConfig,
    url: &str,
    budget: Duration,
) -> Measurement<(u64, Duration)> {
    let client = client(proxy)?;
    let mut result = ProxySpeedTestResult::default();
    let status = timeout(budget, async {
        let (body, _permit) = request(&client, url, DOWNLOAD_BYTES).await?;
        super::download(body, DOWNLOAD_BYTES, &client, url, &mut result, |_| true).await
    })
    .await
    .map_err(|_| TIMEOUT)?;
    if status != Err("proxy_speed_short") {
        status?;
    }
    Ok((
        result.downloaded_bytes,
        Duration::from_millis(result.elapsed_ms),
    ))
}

#[test]
fn throughput_uses_decimal_megabits_and_a_nonzero_time_window() {
    assert_eq!(megabits_per_second(1_000_000, Duration::from_secs(1)), 8.0);
    assert_eq!(
        megabits_per_second(1_048_576, Duration::from_secs(2)),
        4.194304
    );
    assert!(megabits_per_second(1_000_000, Duration::ZERO).is_finite());
    assert_eq!(DOWNLOAD_URL, "https://speed.cloudflare.com/__down");
}

#[test]
fn result_serializes_only_redacted_measurement_fields() {
    let result = ProxySpeedTestResult {
        proxy_id: "proxy_synthetic".into(),
        downloaded_bytes: DOWNLOAD_BYTES,
        elapsed_ms: 1000,
        download_mbps: Some(41.94304),
        error_code: None,
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        serde_json::json!({
            "proxyId": "proxy_synthetic", "downloadedBytes": DOWNLOAD_BYTES,
            "elapsedMs": 1000, "downloadMbps": 41.94304, "errorCode": null,
            "measuredAtMs": 0, "peakMbps": null, "idleMs": null, "loadedMs": null,
            "rates": [], "latencies": [], "historyUnavailable": false,
        })
    );
}

fn binary(body: impl Into<Body>) -> Response<Body> {
    Response::builder()
        .header("content-type", "application/octet-stream")
        .body(body.into())
        .unwrap()
}

async fn mock_proxy() -> (ProxyConfig, tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let received = hits.clone();
    let app = Router::new()
        .route(
            "/download",
            get(move |headers: HeaderMap, uri: axum::http::Uri| {
                let received = received.clone();
                async move {
                    if uri.query() == Some("bytes=0") {
                        return binary(Body::empty());
                    }
                    assert_eq!(uri.query().unwrap(), format!("bytes={DOWNLOAD_BYTES}"));
                    received.fetch_add(1, Ordering::SeqCst);
                    assert!(headers.contains_key("proxy-authorization"));
                    assert!(!headers.contains_key("authorization"));
                    assert_eq!(headers["accept-encoding"], "identity");
                    assert_eq!(headers["cache-control"], "no-store");
                    binary(vec![7; DOWNLOAD_BYTES as usize])
                }
            }),
        )
        .route(
            "/paced",
            get(|uri: axum::http::Uri| async move {
                if uri.query() == Some("bytes=0") {
                    return binary(Body::empty());
                }
                binary(Body::from_stream(futures_util::stream::unfold(
                    0_u32,
                    |n| async move {
                        if n >= 100 {
                            return None;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Some((Ok::<_, std::io::Error>(vec![7; 1024]), n + 1))
                    },
                )))
            }),
        )
        .route(
            "/auth",
            get(|| async { StatusCode::PROXY_AUTHENTICATION_REQUIRED }),
        )
        .route(
            "/rejected",
            get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [("location", "http://unreachable.invalid/download")],
                )
            }),
        )
        .route("/invalid", get(|| async { "Synthetic error page" }))
        .route("/short", get(|| async { binary("short") }))
        .route(
            "/large",
            get(|| async { binary(vec![0; DOWNLOAD_BYTES as usize + 1]) }),
        )
        .route(
            "/encoded",
            get(|| async {
                let mut response = binary(vec![0; DOWNLOAD_BYTES as usize]);
                response.headers_mut().insert(
                    "content-encoding",
                    axum::http::HeaderValue::from_static("gzip"),
                );
                response
            }),
        )
        .route(
            "/chunked",
            get(|| async {
                let chunks = futures_util::stream::iter([
                    Ok::<_, std::io::Error>(vec![0_u8; DOWNLOAD_BYTES as usize]),
                    Ok(vec![0_u8; 1]),
                ]);
                binary(Body::from_stream(chunks))
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                binary(vec![0; DOWNLOAD_BYTES as usize])
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = ProxyConfig::parse(&format!(
        "http://synthetic:secret@{}",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (proxy, server, hits)
}

#[tokio::test]
async fn download_uses_only_the_selected_proxy_and_counts_the_payload() {
    let (proxy, server, hits) = mock_proxy().await;
    let (bytes, elapsed) = download(
        &proxy,
        "http://unreachable.invalid/download",
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    assert_eq!(bytes, DOWNLOAD_BYTES);
    assert!(elapsed >= Duration::from_millis(1));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn malformed_downloads_and_failures_never_become_zero_speed_results() {
    let (proxy, server, hits) = mock_proxy().await;
    for (path, expected) in [
        ("auth", error_codes::PROXY_CHECK_AUTH_FAILED),
        ("rejected", error_codes::PROXY_CHECK_REJECTED),
        ("redirect", error_codes::PROXY_CHECK_REJECTED),
        ("invalid", error_codes::PROXY_CHECK_INVALID_RESPONSE),
        ("short", error_codes::PROXY_CHECK_INVALID_RESPONSE),
        ("large", error_codes::PROXY_CHECK_INVALID_RESPONSE),
        ("encoded", error_codes::PROXY_CHECK_INVALID_RESPONSE),
        ("chunked", error_codes::PROXY_CHECK_INVALID_RESPONSE),
        ("slow", error_codes::PROXY_CHECK_TIMEOUT),
    ] {
        let code = download(
            &proxy,
            &format!("http://unreachable.invalid/{path}"),
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert_eq!(code, expected, "{path}");
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "redirect must not be followed"
    );
    server.abort();
}

#[tokio::test]
async fn fifo_queue_handles_active_and_waiting_cancellation_and_rejects_duplicate_runs() {
    let id = || uuid::Uuid::new_v4().to_string();
    let started = std::sync::Mutex::new(Vec::new());
    let active_id = id();
    let wait_id = id();
    let mut first = Box::pin(queued("first", active_id.clone(), async {
        started.lock().unwrap().push(1);
        std::future::pending::<crate::local_pool::error::Result<()>>().await
    }));
    let mut second = Box::pin(queued("second", wait_id.clone(), async {
        started.lock().unwrap().push(2);
        Ok(())
    }));
    let mut third = Box::pin(queued("third", id(), async {
        started.lock().unwrap().push(3);
        Err::<(), _>(crate::local_pool::error::LocalPoolError::invalid_state(
            "fixture",
        ))
    }));
    let mut fourth = Box::pin(queued("fourth", id(), async {
        started.lock().unwrap().push(4);
        Ok(())
    }));
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    assert!(futures_util::poll!(&mut third).is_pending());
    assert!(futures_util::poll!(&mut fourth).is_pending());
    assert!(queued("first", id(), async { Ok(()) }).await.is_err());
    assert!(!cancel("first", &wait_id));
    assert!(cancel("second", &wait_id));
    assert!(second.await.unwrap().is_none());
    assert_eq!(*started.lock().unwrap(), [1]);
    assert!(cancel("first", &active_id));
    assert!(first.await.unwrap().is_none());
    assert!(futures_util::poll!(&mut fourth).is_pending());
    assert!(third.await.is_err());
    assert!(fourth.await.unwrap().is_some());
    assert_eq!(*started.lock().unwrap(), [1, 3, 4]);
    assert!(!cancel("first", &active_id));
}

#[tokio::test]
async fn paced_download_stops_at_time_cap_with_real_samples_and_separate_latency() {
    let (proxy, server, _) = mock_proxy().await;
    let count = AtomicUsize::new(0);
    let mut result = ProxySpeedTestResult::default();
    measure(
        &proxy,
        "http://unreachable.invalid/paced",
        102_400,
        &mut result,
        |_| {
            count.fetch_add(1, Ordering::SeqCst);
            true
        },
    )
    .await
    .unwrap();
    assert_eq!(result.elapsed_ms, END_MS);
    assert_eq!(result.rates.len(), 32);
    assert!(result.downloaded_bytes > 0 && result.downloaded_bytes < 102_400);
    assert!(result.download_mbps.unwrap() > 0.0);
    assert!(result.idle_ms.is_some() && result.loaded_ms.is_some());
    assert!(count.load(Ordering::SeqCst) >= 32);
    server.abort();
}

#[test]
fn a_stalled_tail_is_not_saved_as_a_successful_measurement() {
    let mut result = ProxySpeedTestResult::default();
    result.rates.extend([(0, 20.0); 24]);
    result.rates.extend([(0, 0.0); 8]);
    assert_eq!(summarize(&mut result), Err(TIMEOUT));
    assert!(result.download_mbps.is_none());
}

#[test]
fn ignores_warmup_and_incomplete_seconds_and_never_scores_short_samples() {
    let mut result = ProxySpeedTestResult::default();
    for rate in [1000.0, 300.0, 20.0, 50.0] {
        result.rates.extend([(0, rate); 4]);
    }
    assert_eq!(summarize(&mut result), Err("proxy_speed_short"));
    assert!(result.download_mbps.is_none());
    result.rates.extend([(0, 30.0); 4]);
    result.rates.push((0, 900.0));
    result.latencies = vec![(100, 500), (2500, 31), (2800, 51)];
    summarize(&mut result).unwrap();
    assert_eq!(result.download_mbps, Some(30.0));
    assert_eq!(result.peak_mbps, Some(50.0));
    assert_eq!(result.loaded_ms, Some(41));
}

#[tokio::test]
async fn invalid_limits_and_failed_start_delivery_do_not_download() {
    let (proxy, server, hits) = mock_proxy().await;
    let result = test("proxy_disconnected".into(), &proxy, 100, |_| false).await;
    assert!(
        test("proxy_invalid".into(), &proxy, 251, |_| panic!())
            .await
            .error_code
            .is_some()
    );
    assert_eq!(
        result.error_code.as_deref(),
        Some(error_codes::PROXY_CHECK_UNAVAILABLE)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test]
async fn unavailable_proxy_never_falls_back_to_the_direct_network() {
    let hits = Arc::new(AtomicUsize::new(0));
    let received = hits.clone();
    let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = target.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            target,
            Router::new().route(
                "/download",
                get(move || {
                    let received = received.clone();
                    async move {
                        received.fetch_add(1, Ordering::SeqCst);
                        "must not be requested"
                    }
                }),
            ),
        )
        .await
        .unwrap();
    });
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = ProxyConfig::parse(&format!(
        "http://synthetic:secret@{}",
        closed.local_addr().unwrap()
    ))
    .unwrap();
    drop(closed);
    let code = download(
        &proxy,
        &format!("http://{address}/download"),
        Duration::from_millis(200),
    )
    .await
    .unwrap_err();
    assert!(
        code == error_codes::PROXY_CHECK_CONNECTION_FAILED
            || code == error_codes::PROXY_CHECK_TIMEOUT
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
}
