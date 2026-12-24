//! No external credentials or DNS. Only the pinned client's socket is replaced;
//! the qualifier, inference worker and payment processor use their own SQL roles.
use super::*;
use crate::{config::Config, inference, outbound::OutboundPolicy, qualification};
use Provider::{Antigravity, Claude, GoogleUltra, KimiAi};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::Value;
use std::time::Duration;
use tower::ServiceExt;
use zenith_relay_core::WireApi::{
    self, ChatCompletions, Gemini, GeminiInteractions, Messages, Responses,
};

mod cloud_code;
mod kimi;
mod native_messages;
mod observations;
mod pairs;
mod ultra;

#[allow(dead_code)]
mod text_store {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/text_fixture_store.rs"
    ));
}

#[allow(dead_code)]
mod payment {
    use crate as zenith_relay_hosted;
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/payment_fixture.rs"
    ));
}

const CREDIT: i64 = 1_000_000;

async fn workspace(db: &PgPool) -> (Uuid, Uuid) {
    let scope = Uuid::new_v4();
    sqlx::query(
        "WITH issuer AS (INSERT INTO relay_hosted.identity_providers VALUES
            (gen_random_uuid(),'https://identity.example','fixture',decode(repeat('11',32),'hex')) RETURNING id),
         scoped AS (INSERT INTO relay_hosted.configuration_revisions SELECT $1,2,1,'qualification',
            'verify_customer_access',h.owner_user_id,issuer.id,ARRAY[gen_random_uuid()],now(),now()+interval '1 hour'
            FROM relay_hosted.installations h,issuer RETURNING id)
         UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=(SELECT id FROM scoped)",
    ).bind(scope).execute(db).await.unwrap();
    let space = sqlx::query_scalar(
        "WITH customer AS (INSERT INTO relay_hosted.users(id) VALUES(gen_random_uuid()) RETURNING id),
         workspace AS (INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customer RETURNING *),
         identity AS (INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id)
             SELECT q.provider_id,decode(repeat('22',32),'hex'),w.owner_user_id
             FROM relay_hosted.configuration_revisions q CROSS JOIN workspace w WHERE q.id=$1 RETURNING *)
         INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest,workspace_id)
            SELECT $1,i.subject_digest,w.id FROM identity i JOIN workspace w ON w.owner_user_id=i.user_id RETURNING workspace_id",
    ).bind(scope).fetch_one(db).await.unwrap();
    (scope, space)
}

async fn key(db: &PgPool, scope: Uuid, space: Uuid) -> String {
    let id = Uuid::new_v4();
    let bearer = format!("rlk_{}.{}", id.simple(), "ac".repeat(32));
    sqlx::query(
        "INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,verifier,user_epoch,installation_epoch,created_at,expires_at)
         SELECT $1,w.id,$2,gen_random_uuid(),'Fixture',$3,u.authorization_epoch,h.authorization_epoch,now(),now()+interval '30 minutes'
         FROM relay_hosted.workspaces w JOIN relay_hosted.users u ON u.id=w.owner_user_id CROSS JOIN relay_hosted.installations h WHERE w.id=$4",
    ).bind(id).bind(scope).bind(digest::digest(&digest::SHA256, bearer.as_bytes()).as_ref()).bind(space).execute(db).await.unwrap();
    bearer
}

fn message(tool: bool) -> Value {
    let (stop, block) = if tool {
        (
            "tool_use",
            json!({"type":"tool_use","id":"toolu_test","name":"echo","input":{"value":"OK"}}),
        )
    } else {
        ("end_turn", json!({"type":"text","text":"done"}))
    };
    json!({"type":"message","id":"msg_test","model":"model","role":"assistant","stop_reason":stop,
        "content":[block],"usage":{"input_tokens":6,"cache_read_input_tokens":2,
            "cache_creation_input_tokens":0,"output_tokens":1}})
}

fn frames(tool: bool) -> String {
    let mut start = message(tool);
    let mut block = start["content"][0].take();
    let stop = start["stop_reason"].take();
    start["content"] = json!([]);
    start["usage"]["output_tokens"] = json!(0);
    let delta = if tool {
        block["input"] = json!({});
        json!({"type":"input_json_delta","partial_json":"{\"value\":\"OK\"}"})
    } else {
        block["text"] = json!("");
        json!({"type":"text_delta","text":"done"})
    };
    [
        json!({"type":"message_start","message":start}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":1}}),
        json!({"type":"message_stop"}),
    ]
    .iter()
    .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
    .collect()
}

#[derive(Clone, Copy)]
enum Scenario {
    Tools,
    StreamedTool { cut: bool },
    Eof,
    WorkerLoss,
}

fn script(scenario: Scenario) -> Vec<oauth_peer::WireStep> {
    let post = "POST /v1/messages?beta=true";
    let mut steps = vec![
        (
            "GET /v1/models",
            "application/json",
            json!({"data":[{"id":"model","type":"model"}],"has_more":false}).to_string(),
        ),
        (post, "application/json", message(true).to_string()),
        (post, "text/event-stream", frames(true)),
    ];
    if matches!(scenario, Scenario::Tools) {
        let mut reply = message(true);
        reply["content"] = json!([
            {"type":"thinking","thinking":"fixture-private-thought","signature":"fixture-signed"},
            {"type":"redacted_thinking","data":"fixture-opaque"},
            reply["content"][0]
        ]);
        steps.push((post, "application/json", reply.to_string()));
    }
    let mut stream = frames(false);
    if matches!(scenario, Scenario::Eof) {
        stream.truncate(stream.find("event: message_stop").unwrap());
    }
    steps.push((post, "text/event-stream", stream));
    steps
        .into_iter()
        .map(|(path, mime, body)| {
            (
                "api.anthropic.com".into(),
                path.into(),
                200,
                mime,
                body.into_bytes(),
            )
        })
        .collect()
}

fn request(key: &str, op: &str, body: &Value) -> Request<Body> {
    let req = if body.is_null() {
        Request::get("/v1/models").body(Body::empty())
    } else {
        let mut body = body.clone();
        let path = if body.get("contents").is_some() {
            if body.as_object_mut().unwrap().remove("stream") == Some(json!(true)) {
                "/v1beta/models/model:streamGenerateContent?alt=sse"
            } else {
                "/v1beta/models/model:generateContent"
            }
        } else if body.get("generation_config").is_some() {
            "/v1beta/interactions"
        } else if body.get("max_tokens").is_some() {
            "/v1/messages"
        } else if body.get("messages").is_some() {
            "/v1/chat/completions"
        } else {
            "/v1/responses"
        };
        Request::post(path)
            .header("content-type", "application/json")
            .header("idempotency-key", op)
            .header("x-session-id", "client-fixture-dialog")
            .body(Body::from(body.to_string()))
    };
    let mut req = req.unwrap();
    if req.uri().path() == "/v1/messages" {
        req.headers_mut()
            .insert("anthropic-version", "2023-06-01".parse().unwrap());
        req.headers_mut().insert("x-api-key", key.parse().unwrap());
    } else if req.uri().path().starts_with("/v1beta/") {
        req.headers_mut()
            .insert("x-goog-api-key", key.parse().unwrap());
    } else {
        req.headers_mut()
            .insert("authorization", format!("Bearer {key}").parse().unwrap());
    }
    req
}

async fn call(app: &Router, key: &str, op: &str, body: &Value, status: u16) -> String {
    let reply = app.clone().oneshot(request(key, op, body)).await.unwrap();
    let actual = reply.status();
    let bytes = to_bytes(reply.into_body(), 65536).await.unwrap();
    let value = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(!value.contains("fixture-private") && !value.contains("relay-grant-v1:"));
    assert!(!value.contains("c2lnbmVk") && !value.contains("fixture-project"));
    assert!(!value.contains("kimi-ai-fixture") && !value.contains("resp_supplier"));
    assert_eq!(actual, status, "{op}: {value}");
    value
}

// Stop only this test's isolated executor, with the downstream still open.
// Backpressure holds the terminal behind the first delivered event.
async fn lose_worker(app: Router, req: Request<Body>, wire: WireApi) {
    use futures_util::StreamExt;
    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = rt.block_on(async {
            let reply = app.oneshot(req).await.unwrap();
            assert_eq!(reply.status(), 200);
            let mut client = reply.into_body().into_data_stream();
            let first = client.next().await.unwrap().unwrap();
            let first = std::str::from_utf8(&first).unwrap();
            assert!(first.contains(match wire {
                Responses => "response.created",
                ChatCompletions => "chat.completion.chunk",
                Messages => "message_start",
                Gemini => "candidates",
                GeminiInteractions => "interaction.created",
            }));
            client
        });
        drop(rt);
        drop(client);
    })
    .await
    .unwrap();
}

async fn recover(
    admin: &PgPool,
    worker: &PgPool,
    space: Uuid,
    retry: impl AsyncFn() -> String,
    lost: bool,
    (client, physical): (WireApi, WireApi),
) {
    let pending: (Uuid, i64, f64, String, Value, String) = sqlx::query_as(
        "SELECT id,held,extract(epoch FROM close_by-clock_timestamp())::double precision,
                execution,jsonb_build_array(input_tokens,cached_tokens,output_tokens),accounting
         FROM relay_hosted.text_requests WHERE workspace_id=$1 AND closed_at IS NULL",
    )
    .bind(space)
    .fetch_one(admin)
    .await
    .unwrap();
    let (id, held, remaining, state, counters, accounting) = pending;
    assert_eq!(state, if lost { "dispatched" } else { "uncertain" });
    // Chat reports nothing until the final usage chunk. Do not infer
    // counts from client bytes or turn a missing output count into zero.
    let unmetered = lost && physical == ChatCompletions;
    assert_eq!(accounting, if unmetered { "held" } else { "pending" });
    let (expected, debit) = match (lost, physical) {
        // Gemini has no opening frame. Its first client-visible candidate
        // comes from the Ultra text delta, which already confirms one token.
        (true, GeminiInteractions) if client == Gemini => (json!([8, 2, 1]), 24),
        (false, _) => (json!([8, 2, 1]), 24),
        (true, Messages | Responses | GeminiInteractions) => (json!([8, 2, 0]), 19),
        (true, WireApi::Gemini) => (json!([8, 2, null]), 19),
        (true, ChatCompletions) => (json!([null, null, null]), 0),
    };
    assert_eq!(counters, expected);
    assert!(remaining > 0.0 && held > 0);
    assert!(retry().await.contains("relay_request_in_progress"));
    assert_eq!(inference::reconcile_due(worker).await.unwrap(), 0);
    payment::assert_wallet_with_holds(admin, space, CREDIT - held, held, 2).await;
    // Wait for the real PostgreSQL cutoff, without rewriting the hold.
    tokio::time::sleep(Duration::from_secs_f64(remaining + 0.1)).await;
    assert_eq!(inference::reconcile_due(worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(worker).await.unwrap(), 0);
    assert!(retry().await.contains("relay_request_result_unavailable"));
    let charge: i64 = sqlx::query_scalar(
        "SELECT charged FROM relay_hosted.text_requests
         WHERE id=$1 AND execution='uncertain' AND basis=$2
             AND accounting=$3 AND closed_at IS NOT NULL",
    )
    .bind(id)
    .bind(if unmetered {
        "policy_waiver"
    } else {
        "provider_partial"
    })
    .bind(if unmetered { "released" } else { "settled" })
    .fetch_one(admin)
    .await
    .unwrap();
    assert_eq!(charge, debit);
    payment::assert_wallet(admin, space, CREDIT - charge, 3).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_qualification_tools_stream_and_accounting_share_one_claude_grant() {
    run(Responses, Messages, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn converted_eof_charges_only_observed_usage_once() {
    run(Responses, Messages, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn converted_worker_loss_recovers_without_replaying_generation() {
    run(Responses, Messages, Scenario::WorkerLoss).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_qualification_tools_stream_and_accounting_share_one_claude_grant() {
    run(ChatCompletions, Messages, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_eof_charges_only_observed_usage_once() {
    run(ChatCompletions, Messages, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_worker_loss_recovers_without_replaying_generation() {
    run(ChatCompletions, Messages, Scenario::WorkerLoss).await;
}

fn initial(wire: WireApi) -> Value {
    let schema =
        json!({"type":"object","properties":{"value":{"type":"string"}},"required":["value"]});
    if wire == Responses {
        json!({"model":"model","input":"echo?","max_output_tokens":64,
            "tools":[{"type":"function","name":"echo","parameters":schema}],
            "tool_choice":{"type":"function","name":"echo"}})
    } else if wire == GeminiInteractions {
        json!({"model":"model","input":"echo?","store":false,
            "tools":[{"type":"function","name":"echo","parameters":schema}],
            "generation_config":{"max_output_tokens":64,
                "tool_choice":{"allowed_tools":{"mode":"any","tools":["echo"]}}}})
    } else if wire == Gemini {
        json!({"contents":[{"role":"user","parts":[{"text":"echo?"}]}],
            "generationConfig":{"maxOutputTokens":64},
            "tools":[{"functionDeclarations":[{"name":"echo","parametersJsonSchema":schema}]}],
            "toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["echo"]}}})
    } else if wire == Messages {
        json!({"model":"model","messages":[{"role":"user","content":"echo?"}],"max_tokens":64,
            "tools":[{"name":"echo","input_schema":schema}],
            "tool_choice":{"type":"tool","name":"echo"}})
    } else {
        json!({"model":"model","messages":[{"role":"user","content":"echo?"}],"max_completion_tokens":64,
            "tools":[{"type":"function","function":{"name":"echo","parameters":schema}}],
            "tool_choice":{"type":"function","function":{"name":"echo"}}})
    }
}

fn interaction_result(stream: &mut Value, call: &Value) {
    assert_eq!(call["type"], "function_call");
    assert_eq!(call["name"], "echo");
    stream["generation_config"]
        .as_object_mut()
        .unwrap()
        .remove("tool_choice");
    stream["input"] = json!([
        {"type":"user_input","content":[{"type":"text","text":"echo?"}]},call,
        {"type":"function_result","call_id":call["id"],"name":"echo","result":"ready"}
    ]);
}

fn follow_up(wire: WireApi, reply: &Value, stream: &mut Value) {
    stream.as_object_mut().unwrap().remove("tool_choice");
    if wire == Responses {
        let tool = &reply["output"][0];
        assert_eq!(tool["type"], "function_call");
        assert_eq!(tool["name"], "echo");
        stream["input"] = json!([
            {"role":"user","content":"echo?"},
            {"type":"function_call","call_id":tool["call_id"],"name":"echo","arguments":tool["arguments"]},
            {"type":"function_call_output","call_id":tool["call_id"],"output":"ready"}
        ]);
    } else if wire == GeminiInteractions {
        assert_eq!(reply["object"], "interaction");
        assert_eq!(reply["status"], "requires_action");
        interaction_result(stream, &reply["steps"][0]);
    } else if wire == Gemini {
        stream.as_object_mut().unwrap().remove("toolConfig");
        let content = &reply["candidates"][0]["content"];
        let call = &content["parts"][0]["functionCall"];
        assert_eq!(call["name"], "echo");
        stream["contents"] = json!([
            {"role":"user","parts":[{"text":"echo?"}]},content,
            {"role":"user","parts":[{"functionResponse":{"id":call["id"],"name":"echo","response":{"value":"ready"}}}]}
        ]);
    } else if wire == Messages {
        assert_eq!(reply["stop_reason"], "tool_use");
        let tool = &reply["content"][0];
        assert_eq!(tool["type"], "tool_use");
        assert_eq!(tool["name"], "echo");
        stream["messages"] = json!([
            {"role":"user","content":"echo?"},
            {"role":"assistant","content":[tool]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":tool["id"],"content":"ready"}]}
        ]);
    } else {
        assert_eq!(reply["choices"][0]["finish_reason"], "tool_calls");
        let call = &reply["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(call["function"]["name"], "echo");
        stream["messages"] = json!([
            {"role":"user","content":"echo?"},
            {"role":"assistant","content":null,"tool_calls":[call]},
            {"role":"tool","tool_call_id":call["id"],"content":"ready"}
        ]);
        stream["stream_options"] = json!({"include_usage":true});
    }
}

async fn after_tool_answer(app: &Router, key: &str, mut turn: Value, events: &str) {
    let mut text = String::new();
    for data in events.lines().filter_map(|line| line.strip_prefix("data:")) {
        let event: Value = serde_json::from_str(data).unwrap();
        if event["event_type"] == "step.delta" {
            assert_eq!(event["delta"]["type"], "text");
            text.push_str(event["delta"]["text"].as_str().unwrap());
        }
    }
    assert_eq!(text, "done");
    turn["input"].as_array_mut().unwrap().extend([
        json!({"type":"model_output","content":[{"type":"text","text":text}]}),
        json!({"type":"user_input","content":[{"type":"text","text":"next question"}]}),
    ]);
    let mut edited = turn.clone();
    edited["input"][2]["result"] = json!("other result");
    assert!(
        call(app, key, "edited-result", &edited, 409)
            .await
            .contains("response_continuation_unavailable")
    );
    let events = call(app, key, "third", &turn, 200).await;
    assert!(events.contains("interaction.completed") && events.contains("done"));
    assert!(!events.contains("fixture-private-stream"));
    call(app, key, "third", &turn, 409).await;
}

fn interrupted(wire: WireApi, body: &str) {
    assert_eq!(body.contains("message_start"), wire == Messages);
    let mut last = Value::Null;
    for (index, event) in body
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .enumerate()
    {
        last = serde_json::from_str(event).unwrap();
        if wire == Responses {
            assert_eq!(last["sequence_number"], index);
        }
    }
    if wire == Responses {
        assert!(body.contains("response.output_text.delta"));
        assert!(!body.contains("response.completed"));
        assert_eq!(last["code"], "relay_outcome_pending");
    } else if wire == GeminiInteractions {
        assert!(body.contains("step.delta") && body.contains("done"));
        assert!(!body.contains("interaction.completed"));
        assert_eq!(last["event_type"], "error");
        assert_eq!(last["error"]["code"], "relay_outcome_pending");
    } else if wire == Gemini {
        assert!(body.contains("candidates") && body.contains("done"));
        assert!(!body.contains("finishReason"));
        assert_eq!(last["error"]["message"], "relay_outcome_pending");
    } else if wire == Messages {
        assert!(body.contains("content_block_delta") && body.contains("done"));
        assert!(!body.contains("message_stop") && !body.contains("response.created"));
        assert_eq!(last["error"]["message"], "relay_outcome_pending");
    } else {
        assert!(body.contains("chat.completion.chunk") && body.contains("done"));
        assert!(!body.contains("[DONE]"));
        assert_eq!(last["error"]["code"], "relay_outcome_pending");
    }
}

async fn run(wire: WireApi, physical: WireApi, scenario: Scenario) {
    run_profile(wire, physical, scenario, None).await;
}

async fn publish_included(admin: &PgPool, item: Uuid) {
    sqlx::query(
        "WITH price AS (INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
          VALUES($1,1,0,0,0) RETURNING item)
         UPDATE relay_hosted.text_model_rules SET admitted=true,purchase_revision=1 WHERE id=(SELECT item FROM price)",
    ).bind(item).execute(admin).await.unwrap();
    text_store::publish_at(admin, item, 1, None, 1, None).await;
}

async fn fund(admin: &PgPool, space: Uuid, pay: &PgPool) {
    let shop = payment::Adapter::new(admin, "sandbox", payment::Adapter::signing_key()).await;
    payment::invoice(admin, space, shop.binding, "invoice", CREDIT).await;
    crate::payments::reconcile_paid(pay, &shop, &shop.paid("paid", "invoice"))
        .await
        .unwrap();
}

async fn controlled_worker(worker: &PgPool, vault: &Vault, policy: &OutboundPolicy) -> Router {
    inference::router(
        worker.clone(),
        ORIGIN,
        vault.clone(),
        policy.clone(),
        inference::WorkerOptions {
            synthetic_load: true,
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn qualify(
    cluster: &Cluster,
    qualifier: &PgPool,
    vault: &Vault,
    policy: &OutboundPolicy,
    profile: &Value,
) -> std::result::Result<(), &'static str> {
    let file = cluster.temp.path().join("qualification.json");
    std::fs::write(&file, profile.to_string()).unwrap();
    let scope = qualification::scope(qualifier, ORIGIN).await.unwrap();
    qualification::check(scope, vault, &file, policy).await
}

async fn observed_turns(db: &PgPool, count: usize) -> Vec<Value> {
    // Samples are best-effort and asynchronous, never part of settlement.
    let rows = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let rows: Vec<Value> = sqlx::query_scalar(
                "SELECT to_jsonb(t) FROM relay_hosted.conversation_turns t ORDER BY observed_turn",
            )
            .fetch_all(db)
            .await
            .unwrap();
            if rows.len() >= count {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("missing claimed conversation sample");
    assert_eq!(rows.len(), count);
    rows
}

async fn verify_turns(
    db: &PgPool,
    requests: &[oauth_peer::Request],
    client: WireApi,
    upstream: WireApi,
    stored: bool,
) {
    let rows = observed_turns(db, requests.len()).await;
    for (i, (row, sent)) in rows.iter().zip(requests).enumerate() {
        assert_eq!(row["observed_turn"], i + 1);
        assert_eq!(row["dialog_tag"], rows[0]["dialog_tag"]);
        assert_eq!(row["client_wire"], client.as_str());
        assert_eq!(row["upstream_wire"], upstream.as_str());
        assert_eq!(row["model"], "model");
        let delivery = match (i, stored) {
            (0, _) => "full",
            (_, true) => "delta",
            _ => "replay",
        };
        assert_eq!(row["delivery"], delivery);
        assert_eq!(row["physical_sends"], 1);
        assert_eq!(row["total_body_bytes"], sent.body.len());
        assert_eq!(row["cached_input_tokens"], 2);
        if upstream == Messages {
            assert_eq!(row["cache_write_tokens"], 0);
        } else {
            assert!(row["cache_write_tokens"].is_null());
        }
        if i > 0 {
            assert_eq!(row["worker_changed"], stored && i == 1);
        }
        if i == 1 {
            assert!(row["first_token_ms"].is_number(), "{row}");
            assert_eq!(row["source_changed"], false);
        }
        let text = row.to_string();
        for forbidden in [
            "fixture",
            "echo?",
            "call_1",
            "toolu_test",
            "interaction_first",
        ] {
            assert!(!text.contains(forbidden));
        }
    }
}

async fn run_profile(wire: WireApi, physical: WireApi, scenario: Scenario, native: Option<bool>) {
    if physical == GeminiInteractions && browser::run_in_google_fixture() {
        return;
    }
    let (cluster, admin, disabled) = fixture().await;
    let provider = match physical {
        Messages => Claude,
        Gemini => Antigravity,
        GeminiInteractions => GoogleUltra,
        Responses | ChatCompletions => KimiAi,
    };
    let endpoint = provider.hosted_endpoint_for(physical).unwrap();
    let ((vault, source), mut steps) = match provider {
        Claude => (
            claude::converted_source(&admin, disabled).await,
            script(scenario),
        ),
        Antigravity | GoogleUltra => (
            browser::google_source(&admin, disabled, provider).await,
            if let Some(store) = native {
                ultra::native_script(store)
            } else if provider == GoogleUltra {
                ultra::script(scenario)
            } else {
                cloud_code::script(scenario)
            },
        ),
        KimiAi => (
            kimi::source(&admin, disabled, &endpoint).await,
            kimi::script(physical, scenario),
        ),
        _ => unreachable!(),
    };
    let stateless = wire == GeminiInteractions && native != Some(true);
    if stateless
        && matches!(
            scenario,
            Scenario::Tools | Scenario::StreamedTool { cut: false }
        )
    {
        steps.push(steps.last().unwrap().clone());
    }
    text_store::install_roles(&cluster, &admin).await;
    let config = Config::parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/config.example.toml"
    )))
    .unwrap();
    let pool = async |role: &str| db::connect(&config, &cluster.dsn(role)).await.unwrap();
    let qualifier = pool("route_qualifier").await;
    let worker = pool("route_worker").await;
    let (scope, space) = workspace(&admin).await;
    let bearer = key(&admin, scope, space).await;
    let other = key(&admin, scope, space).await;
    let item = Uuid::new_v4();
    let mut spec = json!({
        "id":item,"scope":scope,"source":source,"source_label":"Fixture","endpoint":endpoint,
        "model":"model","provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "max_input_bytes":4000,"max_output_tokens":64,"tokens_per_byte":1,"overhead_tokens":0,
        "close_after_s":65,"valid_for_s":3600,
        "conversion":{"client_wire":wire,"features":["function_tools","tool_choice"]}
    });
    let profile = if let Some(store) = native {
        spec.as_object_mut().unwrap().remove("conversion");
        spec["interaction"] = json!({"store":store,"features":["function_tools","tool_choice"]});
        "interaction"
    } else {
        "conversion"
    };
    let db = admin.clone();
    let (http, peer) = oauth_peer::serve_controlled(steps, "", move |i| {
        let db = db.clone();
        async move {
            if i >= 3 {
                let held: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM relay_hosted.text_requests r
                     JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
                     JOIN relay_hosted.wallets w ON w.workspace_id=r.workspace_id
                     WHERE r.execution='dispatched' AND r.accounting='held' AND r.held>0
                     AND w.reserved_micro_usd=r.held AND a.item=$1 AND a.bound_micro_usd=0)",
                )
                .bind(item)
                .fetch_one(&db)
                .await
                .unwrap();
                assert!(held);
            }
        }
    })
    .await;
    let (_, mut policy) = device_intake::saved_binding(source, &endpoint, true);
    policy.fixture_client = Some(http);
    let check =
        async |profile: &Value| qualify(&cluster, &qualifier, &vault, &policy, profile).await;
    let mut invalid = spec.clone();
    invalid[profile]["features"] = json!(["reasoning"]);
    assert!(check(&invalid).await.is_err());
    check(&spec).await.unwrap();
    check(&spec).await.unwrap();
    let mut different = spec.clone();
    different[profile]["features"] = json!(["function_tools"]);
    assert!(check(&different).await.is_err());
    let alternate = if wire == Responses {
        ChatCompletions
    } else {
        Responses
    };
    let mut different = spec.clone();
    if let Some(store) = native {
        different[profile]["store"] = json!(!store);
    } else {
        different[profile]["client_wire"] = json!(alternate);
    }
    assert!(check(&different).await.is_err());
    publish_included(&admin, item).await;
    let app = controlled_worker(&worker, &vault, &policy).await;
    let models = call(&app, &bearer, "models", &Value::Null, 200).await;
    let models: Value = serde_json::from_str(&models).unwrap();
    assert_eq!(models["data"][0]["supported_endpoint_types"], json!([wire]));
    let mut first = initial(wire);
    if let Some(store) = native {
        assert_eq!(
            models["data"][0]["relay_interaction_profiles"],
            json!([{"store":store,"features":spec[profile]["features"],"stream":false}])
        );
        first["store"] = json!(!store);
        call(&app, &bearer, "wrong-mode", &first, 400).await;
        first["store"] = json!(store);
    }
    let expected = if native == Some(true) {
        json!([])
    } else {
        spec[profile]["features"].clone()
    };
    assert_eq!(models["data"][0]["relay_http_features"], expected);
    if wire == Messages {
        assert_eq!(models["data"][0]["relay_http_stream_features"], json!([]));
    }
    call(&app, &bearer, "other-wire", &initial(alternate), 400).await;
    let mut stream = first.clone();
    stream["stream"] = json!(true);
    call(&app, &bearer, "not-qualified", &stream, 400).await;
    call(&app, &bearer, "not-funded", &first, 402).await;
    let probe = json!({"id":Uuid::new_v4(),"scope":scope,"stream_inventory":item});
    check(&probe).await.unwrap();
    check(&probe).await.unwrap();
    if wire == Messages {
        let models = call(&app, &bearer, "models", &Value::Null, 200).await;
        let models: Value = serde_json::from_str(&models).unwrap();
        assert_eq!(models["data"][0]["relay_http_stream_features"], expected);
    }
    fund(&admin, space, &pool("route_payment").await).await;
    if let Some(store) = native {
        let restarted = controlled_worker(&worker, &vault, &policy).await;
        ultra::exercise(
            &admin,
            space,
            app,
            restarted,
            (&bearer, &other),
            first,
            store,
        )
        .await;
        let requests = peer.await.unwrap();
        ultra::verify_native(&requests, store);
        verify_turns(&admin, &requests[3..], wire, physical, store).await;
        return;
    }
    if matches!(scenario, Scenario::Eof | Scenario::WorkerLoss) {
        let lost = matches!(scenario, Scenario::WorkerLoss);
        if lost {
            lose_worker(app, request(&bearer, "cut", &stream), wire).await;
        } else {
            let body = call(&app, &bearer, "cut", &stream, 200).await;
            interrupted(wire, &body);
            drop(app);
        }
        assert_eq!(peer.await.unwrap().len(), 4);
        let fresh = pool("route_worker").await;
        let restarted = controlled_worker(&fresh, &vault, &policy).await;
        let retry = async || call(&restarted, &bearer, "cut", &stream, 409).await;
        recover(&admin, &fresh, space, retry, lost, (wire, physical)).await;
        return;
    }
    if matches!(scenario, Scenario::StreamedTool { .. }) {
        assert_eq!((wire, physical), (GeminiInteractions, ChatCompletions));
        first["stream"] = json!(true);
    }
    let reply = call(&app, &bearer, "first", &first, 200).await;
    for hidden in [
        "fixture-private-thought",
        "fixture-opaque",
        "fixture-signed",
    ] {
        assert!(!reply.contains(hidden));
    }
    let response: Value = if let Scenario::StreamedTool { cut } = scenario {
        let (step, terminal) = kimi::streamed_call(&reply);
        if cut {
            assert!(terminal.is_none());
            assert!(reply.contains("relay_outcome_pending"));
            // Even reconciliation of known usage cannot commit a partial call.
            let retry = async || call(&app, &bearer, "first", &first, 409).await;
            recover(&admin, &worker, space, retry, false, (wire, physical)).await;
            interaction_result(&mut stream, &step);
            assert!(
                call(&app, &bearer, "after-cut", &stream, 409)
                    .await
                    .contains("response_continuation_unavailable")
            );
            payment::assert_wallet(&admin, space, CREDIT - 24, 5).await;
            assert_eq!(peer.await.unwrap().len(), 4);
            return;
        }
        let mut interaction = terminal.unwrap();
        interaction["steps"] = json!([step]);
        interaction
    } else {
        serde_json::from_str(&reply).unwrap()
    };
    follow_up(wire, &response, &mut stream);
    assert!(
        call(&app, &bearer, "first", &first, 409)
            .await
            .contains("relay_request_result_unavailable")
    );
    payment::assert_wallet(&admin, space, CREDIT - 24, 3).await;
    let mut receipts = 3;
    if wire == GeminiInteractions {
        let mut tampered = stream.clone();
        tampered["input"][1]["arguments"]["value"] = json!("modified");
        assert!(
            call(&app, &bearer, "changed-history", &tampered, 409)
                .await
                .contains("response_continuation_unavailable")
        );
        let mut reference = stream.clone();
        reference["previous_interaction_id"] = response["id"].clone();
        call(&app, &bearer, "no-stored-id", &reference, 400).await;
        // The altered history is rejected after hold, before dispatch;
        // the malformed reference never reaches reservation.
        receipts += 2;
        payment::assert_wallet(&admin, space, CREDIT - 24, receipts).await;
    }
    let restarted = controlled_worker(&worker, &vault, &policy).await;
    for (worker, key, op) in [(&app, &other, "other"), (&restarted, &bearer, "restart")] {
        assert!(
            call(worker, key, op, &stream, 409)
                .await
                .contains("response_continuation_unavailable")
        );
        receipts += 2;
        payment::assert_wallet(&admin, space, CREDIT - 24, receipts).await;
    }
    let events = call(&app, &bearer, "second", &stream, 200).await;
    assert!(!events.contains("fixture-private-stream"));
    if wire == Responses {
        assert!(
            events.contains("response.output_text.delta") && events.contains("response.completed"),
            "{events}"
        );
    } else if wire == GeminiInteractions {
        assert!(events.contains("interaction.created") && events.contains("step.delta"));
        assert!(events.contains("done") && events.contains("interaction.completed"));
        assert!(!events.contains("response.created") && !events.contains("[DONE]"));
    } else if wire == Gemini {
        assert!(
            events.contains("candidates") && events.contains("done"),
            "{events}"
        );
        assert!(events.contains("\"finishReason\":\"STOP\"") && events.contains("usageMetadata"));
        assert!(!events.contains("continuationToken") && !events.contains("[DONE]"));
    } else if wire == Messages {
        assert!(events.contains("message_start") && events.contains("content_block_delta"));
        assert!(events.contains("done") && events.contains("message_stop"));
        assert!(!events.contains("response.created") && !events.contains("response.completed"));
    } else {
        assert!(events.contains("chat.completion.chunk") && events.contains("done"));
        assert!(events.ends_with("data: [DONE]\n\n"));
        assert_eq!(events.matches("\"total_tokens\":9").count(), 1);
    }
    assert_eq!(events.contains("message_start"), wire == Messages);
    call(&app, &bearer, "second", &stream, 409).await;
    payment::assert_wallet(&admin, space, CREDIT - 48, receipts + 2).await;
    let turns = if stateless {
        after_tool_answer(&app, &bearer, stream, &events).await;
        payment::assert_wallet(&admin, space, CREDIT - 72, receipts + 6).await;
        3
    } else {
        2
    };
    let completed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
         JOIN relay_hosted.text_purchase_results v USING(attempt_id)
         WHERE a.item=$1 AND r.charged=24 AND (r.input_tokens,r.cached_tokens,r.output_tokens)=(8,2,1)
         AND v.valued_micro_usd=0 AND r.closed_at IS NOT NULL",
    ).bind(item).fetch_one(&admin).await.unwrap();
    assert_eq!(completed, turns);
    let claims: i32 = sqlx::query_scalar(
        "SELECT cardinality(claims) FROM relay_hosted.partner_claim_windows WHERE connection_id=$1",
    )
    .bind(source)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(i64::from(claims), turns);
    let requests = peer.await.unwrap();
    assert_eq!(requests.len(), 3 + turns as usize);
    if stateless {
        let path = match physical {
            Gemini => "/request/contents",
            Responses => "/input",
            ChatCompletions | Messages => "/messages",
            GeminiInteractions => unreachable!(),
        };
        let mut second: Value = serde_json::from_slice(&requests[4].body).unwrap();
        let last: Value = serde_json::from_slice(&requests[5].body).unwrap();
        if physical == Messages {
            // Claude moves the last breakpoint from the tool result to the
            // new question. No tool data or signed block should change.
            let marker = second["messages"][2]["content"][0]
                .as_object_mut()
                .unwrap()
                .remove("cache_control")
                .unwrap();
            assert_eq!(marker, json!({"type":"ephemeral","ttl":"1h"}));
            assert_eq!(last["messages"][4]["content"][0]["cache_control"], marker);
        }
        let earlier = second.pointer(path).unwrap().as_array().unwrap();
        let later = last.pointer(path).unwrap().as_array().unwrap();
        assert_eq!(later.len(), earlier.len() + 2);
        assert_eq!(&later[..earlier.len()], earlier);
        assert!(later[earlier.len()].to_string().contains("done"));
        assert!(later.last().unwrap().to_string().contains("next question"));
        assert!(!last.to_string().contains("fixture-private-stream"));
    }
    verify_turns(&admin, &requests[3..], wire, physical, false).await;
    if provider == Antigravity {
        cloud_code::verify(&requests[1..]);
        return;
    }
    if provider == GoogleUltra {
        ultra::verify(&requests[1..]);
        return;
    }
    if provider == KimiAi {
        kimi::verify(physical, &requests[1..]);
        return;
    }
    for req in &requests[1..] {
        assert!(req.headers.contains("Bearer fixture-private-token"));
        assert!(!req.headers.contains("idempotency-key"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert!(payload["messages"].is_array() && payload.get("input").is_none());
        assert_eq!(payload["max_tokens"], 64);
    }
    let second: Value = serde_json::from_slice(&requests[4].body).unwrap();
    let blocks = &second["messages"][1]["content"];
    assert_eq!(blocks[0]["thinking"], "fixture-private-thought");
    assert_eq!(blocks[0]["signature"], "fixture-signed");
    assert_eq!(blocks[1]["type"], "redacted_thinking");
    assert_eq!(blocks[1]["data"], "fixture-opaque");
    assert_eq!(blocks[2]["id"], "toolu_test");
    assert_eq!(second["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(
        second["messages"][2]["content"][0]["tool_use_id"],
        "toolu_test"
    );
}
