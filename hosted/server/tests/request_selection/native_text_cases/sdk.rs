use super::*;
use crate::caddy::{Edge, origin, reserve};

async fn sdk_case(wire: WireApi, model: &str, protocol: &str, charge: i64) {
    let port = reserve();
    let f = Fixture::setup_at(&origin(&port), false).await;
    let control =
        Listener::start(Router::new().fallback(|| async { axum::http::StatusCode::NOT_FOUND }))
            .await;
    let port_of = |listener: &Listener| reqwest::Url::parse(&listener.url).unwrap().port().unwrap();
    let edge = Edge::start(port, port_of(&control), Some(port_of(&f.server)), None).await;
    let source = qualify_native(&f, wire, model).await;
    token_count::check(&f, source.item, f.space, 1, "verified").await;

    let frames = match wire {
        WireApi::Messages => message_frames().to_vec(),
        WireApi::Gemini => gemini_frames().to_vec(),
        _ => unreachable!(),
    };
    let arm = |frames: &[Bytes]| {
        let writer = StreamWriter::arm(&source, "text/event-stream");
        for frame in frames {
            writer.write(frame.clone());
        }
    };
    arm(&frames);
    text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
        .await
        .unwrap();
    arm(&frames);
    let run = async |mode| {
        python_sdk::run(
            "RELAY_TEST_NATIVE_PYTHON",
            "native_sdk_smoke.py",
            &edge,
            &f.bearer,
            &[protocol, model, mode],
        )
        .await;
    };
    run("complete").await;

    payment::assert_wallet(&f.admin, f.space, CREDIT - 2 * charge, 5).await;
    assert_eq!(
        source.provider.sends.load(SeqCst),
        5,
        "JSON and SSE checks, one count, two generations, no duplicate sends"
    );

    let partial = if wire == WireApi::Messages { 3 } else { 1 };
    arm(&frames[..partial]);
    run("interrupt").await;
    let held: i64 = sqlx::query_scalar(
        "SELECT reserved_micro_usd FROM relay_hosted.wallets WHERE workspace_id=$1",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(held > 0);
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 2 * charge - held, held, 6).await;
    assert_eq!(source.provider.sends.load(SeqCst), 6);
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, Caddy, and RELAY_TEST_NATIVE_PYTHON"]
async fn sdk_claude_over_https_supports_count_json_sse_and_recovery() {
    sdk_case(WireApi::Messages, CLAUDE, "messages", 21).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, Caddy, and RELAY_TEST_NATIVE_PYTHON"]
async fn sdk_gemini_over_https_supports_count_json_sse_and_recovery() {
    sdk_case(WireApi::Gemini, GEMINI, "gemini", 41).await;
}
