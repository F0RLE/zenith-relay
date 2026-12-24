//! Check the physical sends, not just the bridge's client-facing output.
use super::*;
use crate::protocol::tool_links::{request_result_ids, response_call_ids};
use partner::Provider;

const OTHER: &str = "other-synthetic-local-secret";

#[tokio::test]
async fn grant_bridges_restore_only_the_issued_native_turn_for_parallel_results() {
    use WireApi::{
        ChatCompletions as Chat, GeminiInteractions as Interactions, Messages, Responses,
    };
    for (provider, upstream, client) in [
        (Provider::KimiAi, Chat, Responses),
        (Provider::KimiCom, Chat, Responses),
        (Provider::KimiAi, Responses, Chat),
        (Provider::KimiCom, Messages, Responses),
        (Provider::Copilot, Responses, Chat),
        (Provider::Copilot, Messages, Responses),
        (Provider::MuseCode, Responses, Chat),
        (Provider::KimiAi, Chat, Interactions),
        (Provider::KimiCom, Chat, Interactions),
        (Provider::Copilot, Responses, Interactions),
        (Provider::Copilot, Messages, Interactions),
        (Provider::MuseCode, Responses, Interactions),
    ] {
        check_replay(provider, upstream, client, false).await;
        if client == Interactions {
            check_replay(provider, upstream, client, true).await;
        }
    }
}

async fn check_replay(provider: Provider, upstream: WireApi, client: WireApi, stream_answer: bool) {
    let label = format!("{provider:?} {client:?} -> {upstream:?}, SSE={stream_answer}");
    let route = provider.route().unwrap();
    let url = url::Url::parse(route.base_url).unwrap();
    let mut calls = if upstream == WireApi::Messages {
        signed_call()
    } else {
        call_reply(upstream)
    };
    parallel_call(upstream, &mut calls);
    match upstream {
        WireApi::ChatCompletions => {
            calls["choices"][0]["message"]["reasoning_content"] = "fixture-thought".into()
        }
        WireApi::Responses => calls["output"].as_array_mut().unwrap().insert(
            0,
            json!({"type":"reasoning","id":"rs_test","status":"completed","summary":[],
                "encrypted_content":"opaque-fixture"}),
        ),
        WireApi::Messages => {}
        _ => unreachable!(),
    }
    let mut steps = tool_steps(
        route.connector,
        &url,
        upstream,
        expected_target(route.connector, &url, upstream, false),
        [&calls, &final_reply(upstream)],
    );
    let stateless = client == WireApi::GeminiInteractions;
    if stateless {
        steps.push(steps[1].clone());
        if stream_answer {
            let (mime, body) = wire_reply(route.connector, upstream, &reply(upstream), true);
            steps[1].1 = expected_target(route.connector, &url, upstream, true);
            steps[1].3 = mime;
            steps[1].4 = body;
        }
    }
    let (tls, peer) = auth_fixture::serve_bytes(steps, "").await;
    let mut gateway = desktop_with_keys(
        route.connector,
        source(route.connector, route.base_url, upstream),
        tls,
        &[("key", LOCAL), ("other", OTHER)],
        Some(partner::AuthorizationRevision([4; 16])),
    )
    .await;
    let path = hosted_text_path(client, MODEL, false).unwrap();
    let send = async |key: &str, dialog: Option<&str>, body: &Value, expected: u16| {
        let mut req = gateway
            .client
            .post(format!("{}{path}", gateway.origin))
            .bearer_auth(key)
            .header("x-codex-installation-id", "shared")
            .json(body);
        if let Some(dialog) = dialog {
            req = req.header("x-session-id", dialog);
        }
        let reply = req.send().await.unwrap();
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, expected, "{label}: {text}");
        assert!(!text.contains("signed-fixture") && !text.contains("opaque-fixture"));
        if expected == 200 && body["stream"] == true {
            let (answer, terminals) = stream::observed(client, text.as_bytes());
            assert_eq!(terminals, 1, "{label}: {text}");
            assert_eq!(answer, "OK", "{label}");
            return json!({"steps":[{"type":"model_output","content":[{"type":"text","text":answer}]}]});
        }
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let mut turn = tool_request(client);
    if client == WireApi::GeminiInteractions {
        turn["store"] = false.into();
    }
    let first = send(LOCAL, Some("one"), &turn, 200).await;
    assert_eq!(response_call_ids(&first, client).count(), 2, "{label}");
    append_result(client, &mut turn, &first);
    if client == WireApi::GeminiInteractions {
        assert!(!first.to_string().contains("fixture-thought"), "{label}");
        let mut by_id = turn.clone();
        by_id["store"] = true.into();
        by_id["previous_interaction_id"] = first["id"].clone();
        by_id["input"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["type"] == "function_result");
        send(LOCAL, Some("one"), &by_id, 409).await;
    } else if client == WireApi::Responses {
        turn["previous_response_id"] = first["id"].clone();
        turn["input"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["type"] == "function_call_output");
    }
    let conflict = if client == WireApi::GeminiInteractions {
        "aborted"
    } else {
        "response_continuation_unavailable"
    };
    for (key, dialog) in [(LOCAL, Some("two")), (OTHER, Some("one")), (LOCAL, None)] {
        let denied = send(key, dialog, &turn, 409).await;
        assert_eq!(denied["error"]["code"], conflict, "{label}");
    }
    if stream_answer {
        turn["stream"] = true.into();
    }
    let answer = send(LOCAL, Some("one"), &turn, 200).await;
    if stateless {
        // A text reply closes the tool loop, not the conversation. The next
        // user turn must still restore the original private tool blocks.
        if stream_answer {
            turn["stream"] = false.into();
        } else {
            assert_eq!(answer["status"], "completed", "{label}");
        }
        let input = turn["input"].as_array_mut().unwrap();
        input.extend_from_slice(answer["steps"].as_array().unwrap());
        input.push(json!({"type":"user_input","content":[{"type":"text","text":"Next"}]}));
        let mut changed = turn.clone();
        changed["input"][3]["result"][0]["text"] = "edited".into();
        send(LOCAL, Some("one"), &changed, 409).await;
        send(LOCAL, Some("one"), &turn, 200).await;
    }
    let sent = peer.await.unwrap();
    gateway.workers.shutdown().await;
    assert_eq!(sent.len(), if stateless { 3 } else { 2 }, "{label}");
    let next: Value = serde_json::from_slice(&sent[1].body).unwrap();
    if stateless {
        let last: Value = serde_json::from_slice(&sent[2].body).unwrap();
        assert_eq!(next["stream"] == true, stream_answer, "{label}");
        assert_ne!(last["stream"], true, "{label}");
        let field = if upstream == WireApi::Responses {
            "input"
        } else {
            "messages"
        };
        let earlier = next[field].as_array().unwrap();
        let later = last[field].as_array().unwrap();
        assert_eq!(later.len(), earlier.len() + 2, "{label}");
        assert_eq!(&later[..earlier.len()], earlier, "{label}");
        assert!(
            later.last().unwrap().to_string().contains("Next"),
            "{label}"
        );
    }
    assert!(next.get("previous_response_id").is_none());
    let ids = response_call_ids(&calls, upstream).collect::<Vec<_>>();
    assert_eq!(
        request_result_ids(&next, upstream).collect::<Vec<_>>(),
        [ids[1], ids[0]],
        "{label}"
    );
    match upstream {
        WireApi::ChatCompletions => {
            assert_eq!(
                next["messages"][1], calls["choices"][0]["message"],
                "{label}"
            )
        }
        WireApi::Messages => {
            assert_eq!(next["messages"][1]["content"], calls["content"], "{label}")
        }
        WireApi::Responses => assert_eq!(
            &next["input"].as_array().unwrap()[1..4],
            calls["output"].as_array().unwrap(),
            "{label}"
        ),
        _ => unreachable!(),
    }
    let events = gateway.events.lock().unwrap();
    assert_eq!(
        events.iter().filter(|e| e.success).count(),
        sent.len(),
        "{label}"
    );
}
