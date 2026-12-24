use super::*;
use deflate::Offer::{Hosted, Siwc};
use futures_util::SinkExt;

#[test]
fn observed_read_errors_use_the_same_bounded_categories_with_or_without_deflate() {
    use WebsocketStreamDetail::*;
    use std::io::{Error, ErrorKind};
    for (kind, expected) in [
        (ErrorKind::ConnectionReset, ReadReset),
        (ErrorKind::ConnectionAborted, ReadAborted),
        (ErrorKind::TimedOut, ReadTimeout),
        (ErrorKind::UnexpectedEof, ReadEof),
        (ErrorKind::Other, ReadIo),
    ] {
        let error = || Error::new(kind, "PRIVATE_TRANSPORT_TEXT");
        assert_eq!(identity_error(error().into()), expected);
        assert_eq!(deflate::read_error(error().into()), expected);
    }
    assert_eq!(
        deflate::read_error(yawc::WebSocketError::FrameTooLarge),
        ReadTooLarge
    );
    assert_eq!(
        identity_error(tungstenite::error::ProtocolError::ResetWithoutClosingHandshake.into()),
        ReadEof
    );
    assert_eq!(WebsocketStreamDetail::close(1012), CloseRestart);
    assert_eq!(WebsocketStreamDetail::close(4001), CloseOther);
}

#[test]
fn frame_conversion_preserves_payloads_and_private_close_codes() {
    use tungstenite::Message as Frame;
    for message in [
        Frame::Text("synthetic 😀 message".into()),
        Frame::Binary(vec![0, 255, 128].into()),
        Frame::Ping(vec![0, 1].into()),
        Frame::Pong(vec![2, 3].into()),
        Frame::Close(Some(tungstenite::protocol::CloseFrame {
            code: 4001.into(),
            reason: "synthetic close 😀".into(),
        })),
    ] {
        assert_eq!(
            send_message(receive_message(message.clone()).unwrap()),
            message
        );
    }
    assert!(matches!(
        receive_message(tungstenite::Message::Close(None)).unwrap(),
        Message::Close {
            code,
            reason,
        } if code == reqwest_websocket::CloseCode::default() && reason.is_empty()
    ));
    assert!(
        receive_message(tungstenite::Message::Frame(
            tungstenite::protocol::frame::Frame::ping(Vec::new())
        ))
        .is_err()
    );
}

fn response() -> axum::http::response::Builder {
    axum::http::Response::builder()
        .version(Version::HTTP_11)
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(CONNECTION, "keep-alive, Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_ACCEPT, "expected")
}

#[test]
fn handshake_requires_exact_accept_and_no_unrequested_features() {
    let valid = response().body("").unwrap().into();
    for offer in [None, Some(Siwc), Some(Hosted)] {
        assert_eq!(validate_handshake(&valid, "expected", offer), Ok(None));
    }
    for invalid in [
        response().status(StatusCode::OK),
        response().version(Version::HTTP_2),
        response().header(SEC_WEBSOCKET_ACCEPT, "other"),
        response().header(SEC_WEBSOCKET_PROTOCOL, "unrequested"),
        response().header(SEC_WEBSOCKET_EXTENSIONS, "permessage-deflate"),
        axum::http::Response::builder().status(StatusCode::SWITCHING_PROTOCOLS),
    ] {
        assert_eq!(
            validate_handshake(&invalid.body("").unwrap().into(), "expected", None),
            Err(())
        );
    }
    assert_eq!(validate_handshake(&valid, "other", Some(Siwc)), Err(()));
}

#[test]
fn siwc_handshake_accepts_only_agreed_deflate_parameters() {
    for (extension, reset_server) in [
        ("permessage-deflate", false),
        ("permessage-deflate; server_no_context_takeover", true),
        (
            "permessage-deflate; client_no_context_takeover; server_no_context_takeover",
            true,
        ),
        ("permessage-deflate; server_max_window_bits=\"12\"", false),
    ] {
        let accepted = response()
            .header(SEC_WEBSOCKET_EXTENSIONS, extension)
            .body("")
            .unwrap()
            .into();
        let (_, codec) = validate_handshake(&accepted, "expected", Some(Siwc))
            .unwrap()
            .unwrap();
        assert!(codec.contains("client_no_context_takeover"));
        assert_eq!(codec.contains("server_no_context_takeover"), reset_server);
        assert_eq!(validate_handshake(&accepted, "expected", None), Err(()));
        if reset_server {
            assert_eq!(
                validate_handshake(&accepted, "expected", Some(Hosted)),
                Ok(Some((Hosted, codec)))
            );
        } else {
            assert_eq!(
                validate_handshake(&accepted, "expected", Some(Hosted)),
                Err(())
            );
        }
    }
    for extension in [
        "permessage-deflate, unknown-extension",
        "permessage-deflate; client_no_context_takeover; client_no_context_takeover",
        "permessage-deflate; server_no_context_takeover=1",
        "permessage-deflate; client_max_window_bits=12",
        "permessage-deflate; server_max_window_bits=07",
        "permessage-deflate; server_max_window_bits=12; server_max_window_bits=10",
    ] {
        let invalid = response()
            .header(SEC_WEBSOCKET_EXTENSIONS, extension)
            .body("")
            .unwrap()
            .into();
        assert_eq!(
            validate_handshake(&invalid, "expected", Some(Siwc)),
            Err(())
        );
    }
    let duplicate = response()
        .header(SEC_WEBSOCKET_EXTENSIONS, "permessage-deflate")
        .header(SEC_WEBSOCKET_EXTENSIONS, "permessage-deflate")
        .body("")
        .unwrap()
        .into();
    assert_eq!(
        validate_handshake(&duplicate, "expected", Some(Siwc)),
        Err(())
    );
}

#[tokio::test]
async fn declined_deflate_keeps_fragmented_utf8_and_control_frames() {
    use axum::{Router, extract::ws::WebSocketUpgrade, routing::get};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/ws",
        get(|upgrade: WebSocketUpgrade| async {
            upgrade.on_upgrade(|mut socket| async move {
                let message = socket.recv().await.unwrap().unwrap();
                assert!(matches!(&message, axum::extract::ws::Message::Text(_)));
                socket.send(message).await.unwrap();
                if let Some(Ok(axum::extract::ws::Message::Ping(bytes))) = socket.recv().await {
                    socket
                        .send(axum::extract::ws::Message::Pong(bytes))
                        .await
                        .unwrap();
                }
            })
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let exchange = async {
        let response = upgrade_siwc(reqwest::Client::new().get(format!("ws://{address}/ws")))
            .await
            .unwrap();
        let mut socket = response.into_websocket().await.unwrap();
        let payload = format!(
            "{}😀suffix",
            "a".repeat(super::super::io::MAX_OUTBOUND_FRAME_BYTES - 1)
        );
        let sent = socket.send_request(payload.clone()).await.unwrap();
        assert_eq!(sent.body_bytes, payload.len() as u64);
        assert_eq!(
            sent.content_encoding,
            crate::usage::RequestContentEncoding::Identity
        );
        assert!(
            matches!(socket.next().await.unwrap().unwrap(), Message::Text(text) if text == payload)
        );
        let ping = reqwest_websocket::Bytes::from_static(b"synthetic-ping");
        socket.send(Message::Ping(ping.clone())).await.unwrap();
        assert!(
            matches!(socket.next().await.unwrap().unwrap(), Message::Pong(bytes) if bytes == ping)
        );
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), exchange).await;
    server.abort();
    result.unwrap();
}

async fn accept_deflate_peer(
    listener: tokio::net::TcpListener,
    offered: deflate::Offer,
    agreed: &str,
) -> yawc::WebSocket<tokio::net::TcpStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use yawc::{Options, Role, WebSocket};

    let (mut io, _) = listener.accept().await.unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        assert!(request.len() < 4096);
        request.push(io.read_u8().await.unwrap());
    }
    let request = String::from_utf8(request).unwrap();
    let header = |name: &str| {
        request
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
            .unwrap()
    };
    assert_eq!(header("sec-websocket-extensions"), offered.header());
    let accept = derive_accept_key(header("sec-websocket-key").as_bytes());
    io.write_all(
        format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: {agreed}\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    WebSocket::from_stream_with_extensions(
        io,
        Role::Server,
        Some(agreed),
        Options::default()
            .with_low_latency_compression()
            .with_compression_threshold(0)
            .with_utf8(),
    )
    .unwrap()
}

#[tokio::test]
async fn siwc_negotiates_deflate_for_large_frames_but_not_small_deltas() {
    use yawc::frame::{Frame, OpCode};
    let text = "synthetic data ".repeat(57_000);
    let body = format!(
        r#"{{"input":["{}"]}}"#,
        &text[..852_502 - r#"{"input":[""]}"#.len()]
    );
    assert_eq!(body.len(), 852_502);
    let expected = body.clone();
    let small = r#"{"input":["synthetic follow-up"]}"#;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        // A bare acceptance keeps the server's dictionary across messages.
        let mut socket = accept_deflate_peer(listener, Siwc, "permessage-deflate").await;
        let frame = socket.next_frame().await.unwrap();
        assert_eq!(frame.opcode(), OpCode::Text);
        assert_eq!(frame.as_str(), expected);
        socket.send(Frame::ping("synthetic")).await.unwrap();
        socket
            .send(Frame::text("synthetic 😀 reply"))
            .await
            .unwrap();
        let pong = socket.next_frame().await.unwrap();
        assert_eq!(pong.opcode(), OpCode::Pong);
        assert_eq!(pong.as_str(), "synthetic");
        assert_eq!(socket.next_frame().await.unwrap().as_str(), small);
        socket
            .send(Frame::text("synthetic 😀 reply"))
            .await
            .unwrap();
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut socket = upgrade_siwc(reqwest::Client::new().get(format!("ws://{address}/ws")))
            .await
            .unwrap()
            .into_websocket()
            .await
            .unwrap();
        let bytes = body.len() as u64;
        let sent = socket.send_request(body).await.unwrap();
        use crate::usage::RequestContentEncoding::{Identity, PerMessageDeflate};
        assert_eq!(sent.content_encoding, PerMessageDeflate);
        assert!((1..bytes / 4).contains(&sent.body_bytes));
        assert!(matches!(socket.next().await.unwrap().unwrap(), Message::Ping(_)));
        socket.flush().await.unwrap();
        assert!(matches!(socket.next().await.unwrap().unwrap(), Message::Text(text) if text == "synthetic 😀 reply"));
        let sent = socket.send_request(small.into()).await.unwrap();
        assert_eq!(sent.content_encoding, Identity);
        assert_eq!(sent.body_bytes, small.len() as u64);
        assert!(matches!(socket.next().await.unwrap().unwrap(), Message::Text(text) if text == "synthetic 😀 reply"));
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn siwc_deflate_threshold_roundtrips_medium_tool_results_and_small_deltas() {
    use crate::usage::RequestContentEncoding::{Identity, PerMessageDeflate};
    let messages = [8191, 8192, 16_384, 32_768, 4096].map(|size| {
        let prefix = r#"{"input":[{"type":"function_call_output","call_id":"synthetic","output":""#;
        let suffix = r#""}]}"#;
        let text = "synthetic tool result ".repeat(size / 20);
        format!(
            "{prefix}{}{suffix}",
            &text[..size - prefix.len() - suffix.len()]
        )
    });
    let expected = messages.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let mut socket = accept_deflate_peer(listener, Siwc, "permessage-deflate").await;
        for message in expected {
            assert_eq!(socket.next_frame().await.unwrap().as_str(), message);
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut socket = upgrade_siwc(reqwest::Client::new().get(format!("ws://{address}/ws")))
            .await
            .unwrap()
            .into_websocket()
            .await
            .unwrap();
        for message in messages {
            let len = message.len() as u64;
            let sent = socket.send_request(message).await.unwrap();
            if len >= 8192 {
                assert_eq!(sent.content_encoding, PerMessageDeflate);
                assert!((1..len / 4).contains(&sent.body_bytes));
            } else {
                assert_eq!(sent.content_encoding, Identity);
                assert_eq!(sent.body_bytes, len);
            }
            eprintln!("SIWC synthetic: {len} JSON bytes, {} sent", sent.body_bytes);
        }
        peer.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hosted_deflate_compresses_the_prefix_not_the_delta_and_bounds_inflated_replies() {
    use crate::usage::RequestContentEncoding::{Identity, PerMessageDeflate};
    use std::time::Duration;
    use yawc::frame::Frame;

    const LIMIT: usize = 16 * 1024;
    let prefix = "Synthetic context. ".repeat(650);
    let delta = r#"{"previous_response_id":"resp_fixture","input":[{"type":"function_call_output","call_id":"tool_fixture","output":"ok"}]}"#;
    let expected = prefix.clone();
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listen.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let mut socket = accept_deflate_peer(
            listen,
            Hosted,
            "permessage-deflate; server_no_context_takeover; client_no_context_takeover",
        )
        .await;
        assert_eq!(socket.next_frame().await.unwrap().as_str(), expected);
        socket.send(Frame::text("a".repeat(LIMIT))).await.unwrap();
        assert_eq!(socket.next_frame().await.unwrap().as_str(), delta);
        socket
            .send(Frame::text("b".repeat(LIMIT + 1)))
            .await
            .unwrap();
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut socket = upgrade_hosted(reqwest::Client::new().get(format!("ws://{address}/")))
            .await
            .unwrap()
            .into_websocket_with_limit(LIMIT)
            .await
            .unwrap();
        let json_bytes = prefix.len();
        let sent = socket.send_request(prefix).await.unwrap();
        assert_eq!(sent.content_encoding, PerMessageDeflate);
        assert!((1..json_bytes as u64 / 4).contains(&sent.body_bytes));
        println!(
            "supplier WS first message: {json_bytes} JSON bytes → {} payload bytes",
            sent.body_bytes
        );
        assert!(
            matches!(socket.next().await, Some(Ok(Message::Text(value))) if value.len() == LIMIT)
        );
        let sent = socket.send_request(delta.into()).await.unwrap();
        assert_eq!(sent.content_encoding, Identity);
        assert_eq!(sent.body_bytes, delta.len() as u64);
        assert!(matches!(socket.next().await, Some(Err(()))));
        peer.await.unwrap();
    })
    .await
    .unwrap();
}
