use super::*;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

fn probe() -> Probe {
    Probe {
        access: Zeroizing::new("gho_synthetic".to_owned()),
        expires: timestamp().unwrap() + 60_000,
    }
}

fn frame(value: Value) -> String {
    let body = value.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len())
}

fn hello(version: u8) -> String {
    frame(json!({"jsonrpc":"2.0","id":1,"result":{"ok":true,"protocolVersion":version}}))
}

fn allowance() -> Value {
    json!({
        "isUnlimitedEntitlement":false,"entitlementRequests":300,"usedRequests":27.5,
        "usageAllowedWithExhaustedQuota":true,"remainingPercentage":90.83,
        "overage":0,"overageAllowedWithExhaustedQuota":false,
        "resetDate":"2027-01-01T00:00:00Z"
    })
}

#[tokio::test]
async fn only_the_verified_sessionless_reads_receive_an_access_token() {
    let (cli, relay) = tokio::io::duplex(128);
    let (mut requests, mut replies) = tokio::io::split(cli);
    let (input, output) = tokio::io::split(relay);
    let runtime = async {
        let mut quota = allowance();
        quota["isUnlimitedEntitlement"] = json!(true);
        quota["entitlementRequests"] = json!(-1);
        let models = json!({"models":[
            {"id":"test-model","name":"Test Model","metadata":{"secret":"private"},
             "capabilities":{"limits":{"max_prompt_tokens":123}, "supports":{"toolCalls":true}},
             "supportedReasoningEfforts":["low","high"],
             "supportedServiceTiers":["flex"],
             "billing":{"multiplier":0.75,"tokenPrices":{"batchSize":1000,"inputPrice":0.01,
                 "cacheReadPrice":0,"cacheWrite1hPrice":0.02,"longContext":{"inputPrice":0.03}},
                 "promo":{"message":"private"}},
             "policy":{"state":"disabled","terms":"private"}},
            {"id":"tool","name":"Helper","utility":true,"capabilities":{}},
            {"id":"custom","name":"Custom","customModel":{"key":"private"},"capabilities":{}}
        ]});
        let quotas = json!({"quotaSnapshots":{
            "premium_interactions":allowance(),"chat":quota,"private":{"token":"gho_synthetic"}
        }});
        for (id, method, reply) in [
            (1, "connect", hello(4)),
            (
                2,
                "models.list",
                frame(json!({"jsonrpc":"2.0","id":2,"result":models})),
            ),
            (
                3,
                "account.getQuota",
                frame(json!({"jsonrpc":"2.0","id":3,"result":quotas})),
            ),
        ] {
            let raw = rpc::frame(&mut requests).await.unwrap();
            let request: Value = serde_json::from_slice(&raw).unwrap();
            let params = if id == 1 {
                json!({})
            } else {
                json!({"gitHubToken":"gho_synthetic"})
            };
            assert_eq!(
                request,
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            );
            let event = frame(json!({"jsonrpc":"2.0","method":"event","params":"private"}));
            replies.write_all(event.as_bytes()).await.unwrap();
            replies.write_all(reply.as_bytes()).await.unwrap();
        }
    };
    let (result, ()) = tokio::join!(probe().read(input, output), runtime);
    let public = serde_json::to_value(result.unwrap()).unwrap();
    assert_eq!(public["models"].as_array().unwrap().len(), 1);
    assert_eq!(
        public["models"][0]["capabilities"]["limits"]["maxPromptTokens"],
        123
    );
    assert_eq!(public["models"][0]["policy"]["state"], "disabled");
    assert_eq!(
        public["models"][0]["supportedServiceTiers"],
        json!(["flex"])
    );
    let prices = &public["models"][0]["billing"]["tokenPrices"];
    assert_eq!(prices["batchSize"], 1000);
    assert_eq!(prices["cacheReadPrice"], 0.0);
    assert_eq!(prices["cacheWrite1hPrice"], 0.02);
    assert_eq!(prices["longContext"]["inputPrice"], 0.03);
    assert!(prices["outputPrice"].is_null());
    assert_eq!(
        public["quotas"]["premiumInteractions"]["usedRequests"],
        27.5
    );
    assert_eq!(public["quotas"]["chat"]["entitlementRequests"], -1);
    assert!(public["quotas"]["completions"].is_null());
    assert!(!public.to_string().contains("private"));
    assert!(!public.to_string().contains("gho_"));
}

#[test]
fn a_broken_reading_does_not_hide_siblings_or_create_a_price() {
    let mut partial = allowance();
    partial["resetDate"] = json!("2027-02-01");
    let mut invalid = allowance();
    invalid["resetDate"] = json!("2027-02-31");
    let body = json!({"quotaSnapshots":{
        "premium_interactions":partial, "chat":invalid, "completions":{"usedRequests":"invalid"}
    }});
    let parsed: Allowances = serde_json::from_str(&body.to_string()).unwrap();
    let quotas = parsed.public().unwrap();
    assert_eq!(
        quotas.premium_interactions.unwrap().reset_date.as_deref(),
        Some("2027-02-01")
    );
    assert!(quotas.chat.is_none() && quotas.completions.is_none());
    for prices in [
        json!({"inputPrice":0.1}),
        json!({"batchSize":0}),
        json!({"batchSize":1000,"longContext":{"cacheWrite1hPrice":-0.1}}),
    ] {
        let body = json!({"models":[{"id":"sample","name":"Sample","capabilities":{},
            "billing":{"tokenPrices":prices}}]});
        let catalog: Catalog = serde_json::from_str(&body.to_string()).unwrap();
        assert!(catalog.public("gho_fixture").unwrap()[0].billing.is_none());
    }
}

#[tokio::test]
async fn untrusted_handshakes_and_oversize_frames_never_receive_credentials() {
    for reply in [
        hello(3),
        hello(5),
        "Content-Length: 3000000\r\n\r\n".into(),
        "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}".into(),
        frame(json!({"jsonrpc":"2.0","id":2,"result":{"ok":true,"protocolVersion":4}})),
        frame(json!({"jsonrpc":"2.0","id":1,"method":"permission.request","params":{}})),
        frame(json!({"jsonrpc":"2.0","id":1,"error":{"message":"private"}})),
    ] {
        let mut output = Vec::new();
        assert_eq!(
            probe().read(reply.as_bytes(), &mut output).await.err(),
            Some(PROTOCOL)
        );
        assert!(!String::from_utf8(output).unwrap().contains("gho_"));
    }
    let mut expired = probe();
    expired.expires = 0;
    let mut output = Vec::new();
    assert_eq!(
        expired.read(hello(4).as_bytes(), &mut output).await.err(),
        Some(RECONNECT)
    );
    assert!(output.is_empty());
}

#[tokio::test]
async fn unavailable_or_invalid_counters_are_not_fabricated_zeroes() {
    let mut invalid = allowance();
    invalid["remainingPercentage"] = json!(150);
    for bad in [
        json!({"jsonrpc":"2.0","id":3,"error":{"message":"gho_synthetic"}}),
        json!({"jsonrpc":"2.0","id":3,"result":{"quotaSnapshots":{"chat":invalid}}}),
        json!({"jsonrpc":"2.0","id":3,"result":{"quotaSnapshots":{"unexpected":allowance()}}}),
    ] {
        let catalog = frame(json!({"jsonrpc":"2.0","id":2,"result":{"models":[]}}));
        let replies = hello(4) + &catalog + &frame(bad);
        let report = probe().read(replies.as_bytes(), Vec::new()).await.unwrap();
        assert_eq!(report.models.unwrap().len(), 0);
        assert!(report.quotas.is_none());
    }
    let echo = frame(json!({"jsonrpc":"2.0","id":2,"result":{"models":[
        {"id":"fixture","name":"gho_synthetic","capabilities":{}}
    ]}}));
    let quotas =
        frame(json!({"jsonrpc":"2.0","id":3,"result":{"quotaSnapshots":{"chat":allowance()}}}));
    let replies = hello(4) + &echo + &quotas;
    let report = probe().read(replies.as_bytes(), Vec::new()).await.unwrap();
    assert!(report.models.is_none());
    assert!(report.quotas.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_stalled_runtime_has_a_bounded_lifetime() {
    let (_other, input) = tokio::io::duplex(32);
    assert_eq!(
        probe().read(input, Vec::new()).await.err(),
        Some(UNAVAILABLE)
    );
}
