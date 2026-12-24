use super::*;
use crate::scheduler::refresh::http::ManagementHttpScope;
use crate::{CapabilityStatus, ProtocolFeature, SourceProtocolBinding, SourceProtocolConfig};
use partner::{Access, Application, Challenge, Login, Progress, Provider, StoredGrant};

#[tokio::test]
async fn kimi_catalog_evidence_is_bound_to_the_actual_route() {
    for (provider, host) in [
        (Provider::KimiAi, "api.kimi.ai"),
        (Provider::KimiCom, "api.kimi.com"),
    ] {
        let route = provider.route().unwrap();
        for &wire in route.upstream {
            let protocol = match wire {
                WireApi::Responses => "response",
                WireApi::Messages => "anthropic",
                WireApi::ChatCompletions => "kimi",
                _ => unreachable!(),
            };
            let payload = json!({"data":[
                {"id":MODEL,"protocol":protocol,"limit":{"context":"131072"},
                 "reasoning":{"type":"only","effort":{"valid":["max","none","low","high","other"]}},
                 "modalities":{"input":["text","image","video"]},"supports_tool_use":true},
                {"id":"plain","limit":{"context":8192},"reasoning":{"type":"none"},
                 "supports_tool_use":false,"tools":{"dynamic_load":true}},
                {"id":"legacy"}
            ]});
            let (tls, peer) =
                auth_fixture::peer(vec![(host, "GET /coding/v1/models", 200, payload)]).await;
            let endpoint = provider.hosted_endpoint_for(wire).unwrap();
            let upstream = source(route.connector, &endpoint, wire);
            let catalog = crate::observed_hosted_catalog_via(&tls, &upstream, None)
                .await
                .unwrap();
            assert_eq!(catalog.models, [MODEL, "plain", "legacy"]);
            assert_eq!(catalog.capabilities.len(), 2);
            let first = &catalog.capabilities[0];
            assert_eq!(first.model_id, MODEL);
            assert_eq!(first.upstream_wire_api, wire);
            assert_eq!(first.status, CapabilityStatus::Unknown);
            assert_eq!(first.token_limits.context, Some(131072));
            assert_eq!(first.reasoning_efforts, ["low", "high", "max"]);
            for feature in [
                ProtocolFeature::Images,
                ProtocolFeature::Reasoning,
                ProtocolFeature::FunctionTools,
            ] {
                assert_eq!(first.features[&feature], CapabilityStatus::Declared);
            }
            assert!(
                !first
                    .features
                    .contains_key(&ProtocolFeature::OtherModalities)
            );
            let second = &catalog.capabilities[1];
            for feature in [ProtocolFeature::Reasoning, ProtocolFeature::FunctionTools] {
                assert_eq!(second.features[&feature], CapabilityStatus::Unsupported);
            }
            let request = &peer.await.unwrap()[0];
            assert!(request.headers.contains(&DEVICE.replace('-', "")));
            assert!(request.headers.contains("kimi-code-cli/2.10.1"));
            assert!(request.headers.contains("kimi_code_cli"));
            assert!(
                request
                    .headers
                    .contains("authorization: Bearer synthetic-upstream")
            );
            assert!(!request.headers.contains(partner::PREFIX));
        }
    }
}

#[tokio::test]
async fn renewed_kimi_device_follows_catalog_quota_and_the_responses_tool_loop() {
    tokio::join!(
        regional_cycle(Provider::KimiAi, "auth.kimi.ai", "api.kimi.ai"),
        regional_cycle(Provider::KimiCom, "auth.kimi.com", "api.kimi.com"),
    );
}

async fn reopen_and_renew(provider: Provider, tls: &reqwest::Client) -> (Application, StoredGrant) {
    let app: Application = serde_json::from_value(json!({
        "provider":provider, "client_id":"fixture", "access":"desktop",
        "extra_usage_disabled":true,"verify_account":true
    }))
    .unwrap();
    let (mut login, challenge) = Login::start(app.clone(), Access::Desktop, "source", tls)
        .await
        .unwrap();
    let Challenge::Device { challenge } = challenge else {
        unreachable!()
    };
    assert!(
        challenge
            .verification_uri
            .ends_with("/device?user_code=TEST")
    );
    tokio::time::sleep(Duration::from_secs(challenge.poll_after_seconds)).await;
    let result = login
        .advance(&challenge.attempt_id, &app, None, tls)
        .await
        .unwrap();
    let Progress::Authorized(grant) = result else {
        unreachable!()
    };
    let sealed = grant.encode().unwrap();
    assert_eq!(json!(grant.info())["canReauthorize"], true);
    assert!(!sealed.contains("workspace-user"));
    let mut reopened =
        StoredGrant::read(provider, "source", grant.expires_at_ms(), &sealed).unwrap();
    let marker = reopened.begin_renewal(&app).unwrap();
    let fenced = StoredGrant::read(provider, "source", grant.expires_at_ms(), &marker).unwrap();
    assert!(fenced.token("source", &app).is_none() && !fenced.can_renew());
    let renewed = reopened.renew(&app, tls).await.unwrap();
    assert!(renewed.completes_renewal(&fenced));
    (app, renewed)
}

async fn regional_cycle(provider: Provider, issuer: &'static str, host: &'static str) {
    let route = provider.route().unwrap();
    let wire = WireApi::ChatCompletions;
    let mut call = call_reply(wire);
    parallel_call(wire, &mut call);
    call["choices"][0]["message"]["reasoning_content"] = "fixture-thought".into();
    let token = "POST /api/oauth/token";
    let submit = "POST /coding/v1/chat/completions";
    let challenge = json!({
        "verification_uri":format!("https://{issuer}/device"),
        "verification_uri_complete":format!("https://{issuer}/device?user_code=TEST"),
        "device_code":"private-device","user_code":"TEST","expires_in":300
    });
    let initial = json!({
        "access_token":"first-token","expires_in":300,"refresh_token":"private-refresh"
    });
    let rotated = json!({
        "access_token":"next-token","expires_in":900,"refresh_token":"new-refresh"
    });
    let models = json!({"data":[
        {"id":MODEL,"limit":{"context":32768},"reasoning":{"type":"both"}}
    ]});
    let usage = json!({"usages":{
        "limit_5h":{"used_ratio":"0.31","reset_time":"2030-01-01T00:00:00Z"}
    }});
    let profile = (
        host,
        "GET /coding/v1/me",
        200,
        json!({"user_id":"workspace-user"}),
    );
    let mut steps = vec![
        (
            issuer,
            "POST /api/oauth/device_authorization",
            200,
            challenge,
        ),
        (issuer, token, 200, initial),
        profile.clone(),
        (issuer, token, 200, rotated),
        profile,
    ];
    steps.extend(vec![(host, "GET /coding/v1/models", 200, models); 3]);
    steps.extend([
        (host, "GET /coding/v1/usages", 200, usage),
        (host, submit, 200, call.clone()),
        (host, submit, 200, reply(wire)),
    ]);
    let (tls, peer) = auth_fixture::peer(steps).await;
    let (app, renewed) = reopen_and_renew(provider, &tls).await;
    let mut upstream = source(route.connector, route.base_url, wire);
    upstream.api_key = renewed.token(&upstream.id, &app).unwrap().into();
    upstream.models.clear();
    let scope = ManagementHttpScope::hosted(Arc::new(auth_fixture::Exchange(tls.clone())));
    let bindings: Vec<_> = route
        .upstream
        .iter()
        .map(|&wire| SourceProtocolBinding::legacy(wire, &[]))
        .collect();
    let read = crate::read_source_models_with_scope(
        &upstream,
        &bindings,
        &SourceProtocolConfig::default(),
        scope.clone(),
    )
    .await
    .read_value
    .unwrap();
    assert!(read.failures.is_empty());
    assert_eq!(read.models, [MODEL]);
    assert_eq!(read.capabilities.len(), 3);
    for &wire in route.upstream {
        assert!(
            read.capabilities
                .iter()
                .any(|c| c.upstream_wire_api == wire && c.token_limits.context == Some(32768))
        );
    }
    upstream.models = read.models;
    let access = KeyAccess {
        connector: route.connector,
        grant_expires_at_ms: Some(renewed.expires_at_ms()),
        extra_usage_disabled: true,
        reserve_basis_points: 0,
    };
    let stats = crate::read_subscription_stats(access, &upstream, scope)
        .await
        .read_value
        .unwrap();
    assert_eq!(stats.quota_windows[0].remaining, 6900);
    assert!(stats.balance_micro_usd.is_none());

    let mut gateway = desktop(route.connector, upstream, tls).await;
    responses_tool_loop(&gateway).await;
    let sent = peer.await.unwrap();
    gateway.workers.shutdown().await;
    let device = sent[0]
        .headers
        .lines()
        .find(|s| s.starts_with("x-msh-device-id: "))
        .unwrap();
    for (index, request) in sent.iter().enumerate() {
        assert!(request.headers.lines().any(|line| line == device));
        if index == 2 {
            assert!(
                request
                    .headers
                    .contains("authorization: Bearer first-token")
            );
        } else if index >= 4 {
            assert!(request.headers.contains("authorization: Bearer next-token"));
            assert!(!request.headers.contains("x-api-key:"));
            assert!(!request.headers.contains(partner::PREFIX));
        }
    }
    assert_eq!(sent[3].form()["refresh_token"], "private-refresh");
    let before: Value = serde_json::from_slice(&sent[9].body).unwrap();
    let after: Value = serde_json::from_slice(&sent[10].body).unwrap();
    assert_eq!(before["prompt_cache_key"], "fixture-session");
    assert_eq!(after["prompt_cache_key"], before["prompt_cache_key"]);
    assert!(after.get("previous_response_id").is_none());
    let messages = after["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0], before["messages"][0]);
    assert_eq!(messages[0]["content"][0]["text"], "Lookup");
    assert_eq!(messages[1], call["choices"][0]["message"]);
    for (id, expected) in [("call_1", "found"), ("call_2", "other")] {
        assert!(
            messages[2..]
                .iter()
                .any(|m| m["tool_call_id"] == id && m["content"] == expected)
        );
    }
    let events = gateway.events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|e| e.success && e.attempt == 1 && e.cached_input_tokens == Some(2))
    );
}

async fn responses_tool_loop(gateway: &Desktop) {
    let send = |mut body: Value| {
        body["prompt_cache_key"] = "fixture-session".into();
        gateway
            .client
            .post(format!("{}/v1/responses", gateway.origin))
            .bearer_auth(LOCAL)
            .json(&body)
            .send()
    };
    let response = send(tool_request(WireApi::Responses)).await.unwrap();
    let status = response.status();
    let first: Value = response.json().await.unwrap();
    assert_eq!(status, 200, "{first}");
    let ids: Vec<_> = first["output"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| &item["call_id"])
        .collect();
    assert_eq!(ids.len(), 2);
    let next = json!({"model":MODEL,"previous_response_id":first["id"],"input":[
        {"type":"function_call_output","call_id":ids[1],"output":"other"},
        {"type":"function_call_output","call_id":ids[0],"output":"found"}
    ]});
    let final_response = send(next).await.unwrap();
    let status = final_response.status();
    let answer: Value = final_response.json().await.unwrap();
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["output"][0]["content"][0]["text"], "OK");
}
