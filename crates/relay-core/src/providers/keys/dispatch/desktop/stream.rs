use super::*;
use crate::providers::auth_fixture::ReplyGate;

// The source speaks SSE (possibly enveloped) or Connect. Split after the first
// text event, not after response headers or a lifecycle event.
fn prefix_len(mime: &str, bytes: &[u8]) -> usize {
    if mime == "application/connect+proto" {
        return 5 + u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
    }
    let body = std::str::from_utf8(bytes).unwrap();
    let (before, _) = body.split_once("\"OK\"").unwrap();
    before.len() + body[before.len()..].find("\n\n").unwrap() + 2
}

// Only complete events count. Responses and Interactions can repeat the text
// in final snapshots; those are neither incremental output nor duplicate deltas.
pub(super) fn observed(wire: WireApi, bytes: &[u8]) -> (String, usize) {
    let body = std::str::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    let mut text = String::new();
    let mut terminals = 0;
    for event in body.split_inclusive("\n\n").filter(|s| s.ends_with("\n\n")) {
        let Some(data) = event.lines().find_map(|line| line.strip_prefix("data:")) else {
            continue;
        };
        if data.trim() == "[DONE]" {
            assert_eq!(wire, WireApi::ChatCompletions);
            terminals += 1;
            continue;
        }
        let frame: Value = serde_json::from_str(data).unwrap();
        let (delta, done) = match wire {
            WireApi::Responses => (
                (frame["type"] == "response.output_text.delta")
                    .then(|| frame["delta"].as_str().unwrap()),
                frame["type"] == "response.completed",
            ),
            WireApi::ChatCompletions => (frame["choices"][0]["delta"]["content"].as_str(), false),
            WireApi::Messages => (
                frame["delta"]["text"].as_str(),
                frame["type"] == "message_stop",
            ),
            WireApi::Gemini => (
                frame["candidates"][0]["content"]["parts"][0]["text"].as_str(),
                frame["candidates"][0]["finishReason"] == "STOP",
            ),
            WireApi::GeminiInteractions => (
                frame["delta"]["text"].as_str(),
                frame["event_type"] == "interaction.completed",
            ),
        };
        if let Some(delta) = delta {
            assert_eq!(terminals, 0, "text after terminal: {body}");
            text.push_str(delta);
        }
        terminals += usize::from(done);
    }
    (text, terminals)
}

async fn exercise_stream(connector: KeyConnector, base: &str, wire: WireApi) {
    let label = format!("{connector:?} {wire:?}");
    let url = url::Url::parse(base).unwrap();
    let host = request_host(connector, &url, wire);
    let action = expected_target(connector, &url, wire, true);
    let (mime, bytes) = wire_reply(connector, wire, &reply(wire), true);
    let offset = prefix_len(mime, &bytes);
    assert!(offset < bytes.len());
    let steps = vec![
        (
            host.clone(),
            action.clone(),
            200,
            mime,
            bytes[..offset].to_vec(),
        ),
        (host.clone(), action, 200, mime, bytes),
    ];
    let (release, resume) = tokio::sync::oneshot::channel();
    let (tls, peer) = auth_fixture::serve_gated(
        vec![host],
        std::future::ready(steps),
        "",
        |_| async {},
        Some(ReplyGate {
            step: 1,
            offset,
            resume,
        }),
    )
    .await;
    let mut gateway = desktop(connector, source(connector, base, wire), tls).await;
    let path = hosted_text_path(wire, MODEL, true).unwrap();
    let send = |prompt| {
        let mut body = crate::sources::text_probe_body(wire, MODEL, prompt, 64, true);
        if wire == WireApi::ChatCompletions {
            body["stream_options"] = json!({"include_usage":true});
        }
        gateway
            .client
            .post(format!("{}{path}", gateway.origin))
            .bearer_auth(LOCAL)
            .json(&body)
            .send()
    };

    // Valid HTTP EOF without the protocol terminal is not a successful answer.
    let cut = send("before-cut").await.unwrap();
    assert_eq!(cut.status(), 200, "{label}");
    let partial = cut.bytes().await.unwrap();
    assert_eq!(observed(wire, &partial), ("OK".into(), 0), "{label}");
    {
        let events = gateway.events.lock().unwrap();
        assert_eq!(events.len(), 1, "{label}");
        assert!(!events[0].success, "{label}");
        assert_eq!(events[0].attempt, 1, "{label}");
        if wire == WireApi::Messages {
            assert_eq!(events[0].input_tokens, Some(8), "{label}");
            assert_eq!(events[0].cached_input_tokens, Some(2), "{label}");
        }
    }
    // Only a fresh client request may consume the second scripted response.
    let mut output = Vec::new();
    let first_text = tokio::time::timeout(Duration::from_secs(5), async {
        let mut response = send("after-cut").await.unwrap();
        assert_eq!(response.status(), 200, "{label}");
        while let Some(chunk) = response.chunk().await.unwrap() {
            output.extend_from_slice(&chunk);
            if !observed(wire, &output).0.is_empty() {
                break;
            }
        }
        response
    })
    .await;
    assert!(first_text.is_ok(), "{label}: no text before terminal");
    let mut response = first_text.unwrap();
    assert_eq!(observed(wire, &output), ("OK".into(), 0), "{label}");
    assert_eq!(gateway.events.lock().unwrap().len(), 1, "{label}");
    release.send(()).unwrap();
    while let Some(chunk) = response.chunk().await.unwrap() {
        output.extend_from_slice(&chunk);
    }
    assert_eq!(observed(wire, &output), ("OK".into(), 1), "{label}");
    let requests = peer.await.unwrap();
    gateway.workers.shutdown().await;
    assert_eq!(requests.len(), 2, "{label}");
    for (request, prompt) in requests.iter().zip(["before-cut", "after-cut"]) {
        assert_eq!(occurrences(&request.body, prompt.as_bytes()), 1, "{label}");
        assert!(!request.headers.contains(LOCAL), "{label}");
    }
    let events = gateway.events.lock().unwrap();
    assert_eq!(events.len(), 2, "{label}");
    assert_ne!(events[0].request_id, events[1].request_id, "{label}");
    let receipt = &events[1];
    assert!(receipt.success && receipt.attempt == 1, "{label}");
    assert_eq!(receipt.input_tokens, Some(8), "{label}");
    assert_eq!(receipt.cached_input_tokens, Some(2), "{label}");
    assert_eq!(receipt.output_tokens, Some(1), "{label}");
}

#[tokio::test]
async fn partner_streams_deliver_text_before_terminal_and_never_replay_a_cut() {
    for (connector, base, wire) in partner_routes() {
        exercise_stream(connector, base, wire).await;
    }
}

#[tokio::test]
#[ignore = "requires ZENITH_OPENCODE_BIN; standalone OpenCode v2 with synthetic loopback Kimi"]
async fn installed_opencode_reads_all_three_kimi_streams() {
    let cli = std::env::var_os("ZENITH_OPENCODE_BIN").expect("select an installed OpenCode CLI");
    let cli = std::path::Path::new(&cli);
    assert!(cli.is_absolute() && cli.is_file());
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap();
    let route = partner::Provider::KimiCom.route().unwrap();
    let url = url::Url::parse(route.base_url).unwrap();
    // Exercise both OpenCode packages against the same HTTP provider. A silent
    // SDK fallback can return the right text over the wrong ingress transport.
    let cases = route
        .upstream
        .iter()
        .map(|&wire| (wire, crate::UsageTransport::Http))
        .chain([(WireApi::Responses, crate::UsageTransport::Websocket)]);
    for (wire, transport) in cases {
        let (mime, body) = wire_reply(route.connector, wire, &reply(wire), true);
        let host = url.host_str().unwrap().to_owned();
        let websocket = transport == crate::UsageTransport::Websocket;
        let mut steps = Vec::new();
        if websocket {
            // Reject only the upstream upgrade, before any prompt is sent.
            // OpenCode must still receive the HTTP stream over its own socket.
            steps.push((
                host.clone(),
                format!("GET {}/responses", url.path().trim_end_matches('/')),
                426,
                "application/json",
                br#"{"error":{"code":"websocket_not_supported"}}"#.to_vec(),
            ));
        }
        steps.push((
            host,
            expected_target(route.connector, &url, wire, true),
            200,
            mime,
            body,
        ));
        let (tls, peer) = auth_fixture::serve_bytes(steps, "").await;
        let upstream = source(route.connector, route.base_url, wire);
        let mut gateway = desktop(route.connector, upstream, tls).await;
        let mut command = std::process::Command::new("bun");
        command
            .current_dir(repo)
            .arg("scripts/check/fixtures/opencode-wire.mjs")
            .arg(cli)
            .arg(&gateway.origin)
            .arg(match transport {
                crate::UsageTransport::Websocket => "ResponsesWebSocket".to_owned(),
                crate::UsageTransport::Http => format!("{wire:?}"),
            });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(0x0800_0000);
        }
        let status = tokio::task::spawn_blocking(move || command.status().unwrap())
            .await
            .unwrap();
        assert!(
            status.success(),
            "OpenCode {wire:?} {transport:?}: {status}"
        );
        let captured = peer.await.unwrap();
        gateway.workers.shutdown().await;
        assert_eq!(captured.len(), 1 + usize::from(websocket));
        if websocket {
            let upgrade = &captured[0];
            assert!(upgrade.body.is_empty());
            assert!(!upgrade.headers.contains(LOCAL));
            assert!(
                upgrade
                    .headers
                    .to_ascii_lowercase()
                    .contains("upgrade: websocket")
            );
        }
        let request = captured.last().unwrap();
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["stream"], true);
        assert_eq!(
            occurrences(&request.body, b"Reply with OK"),
            1,
            "OpenCode {wire:?} {transport:?}: {} request bytes",
            request.body.len()
        );
        assert!(request.headers.contains(&DEVICE.replace('-', "")));
        assert!(!request.headers.contains(LOCAL));
        let events = gateway.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].transport, transport);
        assert!(events[0].success && events[0].attempt == 1);
        assert_eq!(events[0].output_tokens, Some(1));
    }
}
