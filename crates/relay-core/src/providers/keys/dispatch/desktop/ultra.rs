use super::*;

const OTHER: &str = "synthetic-second-secret";
const WIRE: WireApi = WireApi::GeminiInteractions;

async fn turn(
    gateway: &Desktop,
    secret: &str,
    session: Option<&str>,
    thread: Option<&str>,
    body: &Value,
) {
    let mut request = gateway
        .client
        .post(format!("{}/v1/interactions", gateway.origin))
        .bearer_auth(secret)
        .header("x-codex-installation-id", "shared-installation")
        .header("x-codex-window-id", "shared-window")
        .header("x-codex-parent-thread-id", "shared-parent")
        .json(body);
    if let Some(session) = session {
        request = request.header("x-session-id", session);
    }
    if let Some(thread) = thread {
        request = request.header("thread-id", thread);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn ultra_replays_only_for_the_same_authenticated_key_dialog_and_login() {
    let route = partner::Provider::GoogleUltra.route().unwrap();
    let url = url::Url::parse(route.base_url).unwrap();
    let signed = json!({"type":"thought","signature":"c3ludGhldGljLXRlc3Q="});
    let call = call_reply(WIRE);
    let mut first = call.clone();
    first["steps"]
        .as_array_mut()
        .unwrap()
        .insert(0, signed.clone());
    let mut start = tool_request(WIRE);
    start["store"] = false.into();
    let mut next = start.clone();
    append_result(WIRE, &mut next, &call);
    let mut expected = next.clone();
    expected["input"].as_array_mut().unwrap().insert(1, signed);
    let session = Some("ultra-session");
    let thread = Some("child-1");
    let login = partner::AuthorizationRevision([8; 16]);
    let new_login = partner::AuthorizationRevision([9; 16]);
    let cases = [
        (Some(login), LOCAL, session, thread, &start, &start),
        (Some(login), OTHER, session, thread, &next, &next),
        (Some(login), LOCAL, Some("second"), thread, &next, &next),
        (Some(login), LOCAL, session, None, &next, &next),
        (Some(login), LOCAL, session, Some("child-2"), &next, &next),
        (Some(login), LOCAL, None, None, &start, &start),
        (Some(login), LOCAL, None, None, &next, &next),
        (None, LOCAL, session, thread, &start, &start),
        (None, LOCAL, session, thread, &next, &next),
        (Some(login), LOCAL, session, thread, &next, &expected),
        (Some(new_login), LOCAL, session, thread, &next, &next),
    ];
    // Rebuilding the runtime with a new access token must not reset the
    // login's replay scope. Re-login with the very same bearer must reset it.
    for (index, (revision, key, session, thread, body, want)) in cases.into_iter().enumerate() {
        let answer = if body == &start {
            first.clone()
        } else {
            final_reply(WIRE)
        };
        let (tls, peer) = auth_fixture::serve(vec![(
            request_host(route.connector, &url, WIRE),
            expected_target(route.connector, &url, WIRE, false),
            200,
            "application/json",
            answer.to_string(),
        )])
        .await;
        let mut upstream = source(route.connector, route.base_url, WIRE);
        if index > 0 {
            upstream.api_key.push_str("-rotated");
        }
        let mut gateway = desktop_with_keys(
            route.connector,
            upstream,
            tls,
            &[("key", LOCAL), ("other", OTHER)],
            revision,
        )
        .await;
        turn(&gateway, key, session, thread, body).await;
        let sent = peer.await.unwrap();
        gateway.workers.shutdown().await;
        let actual: Value = serde_json::from_slice(&sent[0].body).unwrap();
        assert_eq!(&actual, want, "case {index}");
        assert!(!sent[0].headers.contains("ultra-session"));
        assert!(!sent[0].headers.contains("shared-installation"));
    }
}
