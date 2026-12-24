//! Observe a native control alongside the conversion tests. The published
//! offer stays on B even while the cheaper physical source A serves it.
use super::*;

const ENDPOINT: &str = "https://provider.example/v1";

struct Control {
    admin: PgPool,
    worker: PgPool,
    vault: Vault,
    policy: OutboundPolicy,
    bearer: String,
    sources: [Uuid; 2],
    _cluster: Cluster,
}

impl Control {
    async fn new(http: reqwest::Client, streaming: bool) -> Self {
        let (cluster, admin, vault) = fixture().await;
        text_store::install_roles(&cluster, &admin).await;
        let cfg = Config::parse(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/config.example.toml"
        )))
        .unwrap();
        let (scope, space) = workspace(&admin).await;
        let bearer = key(&admin, scope, space).await;
        let worker = db::connect(&cfg, &cluster.dsn("route_worker"))
            .await
            .unwrap();
        let pay = db::connect(&cfg, &cluster.dsn("route_payment"))
            .await
            .unwrap();
        fund(&admin, space, &pay).await;
        let sources = [Uuid::new_v4(), Uuid::new_v4()];
        let mut entries = vec![];
        for (i, source) in sources.into_iter().enumerate() {
            let item = Uuid::new_v4();
            vault
                .put(
                    source,
                    Purpose::Provider,
                    0,
                    format!("fixture-supplier-{i}").as_bytes(),
                )
                .await
                .unwrap();
            entries.push(json!({"source":source,"endpoint":ENDPOINT,"ipv4":"1.1.1.1"}));
            sqlx::query(
                "WITH stock AS (
                    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,
                        proxy_revision,uses_proxy,base_url,model,source_label,max_input_bytes,
                        max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until,direct_ipv4)
                    VALUES($1,$2,$3,1,0,false,$4,'model','Fixture',4000,64,1,0,65,now()+interval '1 hour','1.1.1.1')
                    RETURNING id,scope_id,model
                 ), cost AS (
                    INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
                    SELECT id,1,$5::int,0,1 FROM stock RETURNING item
                 ) INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
                 SELECT id,scope_id,model,true,1 FROM stock JOIN cost ON item=id",
            )
            .bind(item)
            .bind(scope)
            .bind(source)
            .bind(ENDPOINT)
            .bind(i as i32 + 1)
            .execute(&admin)
            .await
            .unwrap();
            if streaming {
                let op = Uuid::new_v4();
                for (step, expected) in [
                    ("prepare", "prepared"),
                    ("claim", "claimed"),
                    ("record", "done"),
                ] {
                    let result: Value =
                        sqlx::query_scalar("SELECT relay_hosted.text_stream_check($1,$2,$3,$4,$5)")
                            .bind(ORIGIN)
                            .bind(scope)
                            .bind(op)
                            .bind(item)
                            .bind(step)
                            .fetch_one(&admin)
                            .await
                            .unwrap();
                    assert_eq!(result["state"], expected);
                }
            }
            if i == 1 {
                text_store::publish_at(&admin, item, 1, None, 1, None).await;
            }
        }
        let mut policy: OutboundPolicy =
            serde_json::from_value(json!({"text_sources":entries})).unwrap();
        policy.fixture_client = Some(http);
        Self {
            admin,
            worker,
            vault,
            policy,
            bearer,
            sources,
            _cluster: cluster,
        }
    }

    async fn router(&self) -> Router {
        controlled_worker(&self.worker, &self.vault, &self.policy).await
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn missing_terminal_after_setup_or_tool_does_not_dispatch_to_the_second_supplier() {
    for tool in [false, true] {
        let start = json!({"object":"response","model":"model","id":"resp_first",
            "output":[],"status":"in_progress","usage":null});
        let mut events = vec![
            json!({"type":"response.created","response":start,"sequence_number":0}),
            json!({"type":"response.in_progress","response":start,"sequence_number":1}),
        ];
        if tool {
            events.push(
                json!({"type":"response.output_item.added","sequence_number":2,
                "output_index":0,"item":{"type":"function_call","name":"echo",
                    "id":"fc_1","call_id":"call_1","arguments":""}}),
            );
        }
        let prefix: String = events
            .iter()
            .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
            .collect();
        let (http, peer) = oauth_peer::serve(vec![(
            "provider.example".into(),
            "POST /v1/responses".into(),
            200,
            "text/event-stream",
            prefix.clone(),
        )])
        .await;
        let f = Control::new(http, true).await;
        let app = f.router().await;
        let body = json!({"model":"model","max_output_tokens":64,"input":"hello","stream":true});
        let stream = call(&app, &f.bearer, "cut", &body, 200).await;
        assert!(stream.starts_with(&prefix), "{stream}");
        assert!(stream.contains("relay_outcome_pending"));
        assert!(
            call(&app, &f.bearer, "cut", &body, 409)
                .await
                .contains("relay_request_in_progress")
        );
        let sends = peer.await.unwrap();
        assert_eq!(sends.len(), 1);
        let rows = observed_turns(&f.admin, 1).await;
        assert_eq!(rows[0]["execution"], "uncertain");
        assert_eq!(rows[0]["physical_sends"], 1);
        assert_eq!(rows[0]["total_body_bytes"], sends[0].body.len());
        assert!(rows[0]["first_token_ms"].is_null());
        assert!(rows[0]["cached_input_tokens"].is_null());
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.text_requests WHERE charged IS NULL AND held>0
             AND claimed_at IS NOT NULL AND closed_at IS NULL",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(held, 1);
        let metrics = app
            .oneshot(
                Request::get("/metrics")
                    .header("host", "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = to_bytes(metrics.into_body(), 256 * 1024).await.unwrap();
        let expected = format!(
            "relay_hosted_text_sse_setup_interruptions_total {}",
            u8::from(!tool)
        );
        assert!(
            std::str::from_utf8(&bytes)
                .unwrap()
                .lines()
                .any(|line| line == expected)
        );
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn tenth_turn_restart_and_source_change_keep_one_private_observation_series() {
    let steps = (1..=11)
        .map(|turn| {
            let mut reply = kimi::responses(false);
            reply["id"] = json!(format!("resp_{turn}"));
            if turn == 11 {
                reply["usage"]
                    .as_object_mut()
                    .unwrap()
                    .remove("input_tokens_details");
            } else {
                reply["usage"]["input_tokens_details"]["cached_tokens"] = json!(0);
            }
            ("provider.example", "POST /v1/responses", 200, reply)
        })
        .collect();
    let (http, peer) = oauth_peer::peer(steps).await;
    let f = Control::new(http, false).await;
    let mut app = f.router().await;
    for turn in 1..=11 {
        if turn == 10 {
            drop(app);
            app = f.router().await;
        }
        if turn == 11 {
            sqlx::query(
                "UPDATE relay_hosted.text_model_rules r SET admitted=false
                 FROM relay_hosted.text_inventory i WHERE i.id=r.id AND i.source_id=$1",
            )
            .bind(f.sources[0])
            .execute(&f.admin)
            .await
            .unwrap();
        }
        let body =
            json!({"model":"model","max_output_tokens":64,"input":"private context ".repeat(turn)});
        let op = format!("turn-{turn}");
        call(&app, &f.bearer, &op, &body, 200).await;
        if turn == 10 {
            call(&app, &f.bearer, &op, &body, 409).await;
        }
    }
    let sends = peer.await.unwrap();
    let rows = observed_turns(&f.admin, 11).await;
    assert_eq!(sends.len(), rows.len());
    for (i, (row, sent)) in rows.iter().zip(&sends).enumerate() {
        let source = usize::from(i == 10);
        assert!(
            sent.headers
                .contains(&format!("Bearer fixture-supplier-{source}"))
        );
        assert_eq!(row["source_id"], json!(f.sources[source]));
        assert_eq!(row["observed_turn"], i + 1);
        assert_eq!(row["dialog_tag"], rows[0]["dialog_tag"]);
        assert_eq!(row["total_body_bytes"], sent.body.len());
        assert_eq!(row["physical_sends"], 1);
        assert_eq!(row["delivery"], "full");
        assert!(row["first_token_ms"].is_null() && row["cache_write_tokens"].is_null());
        assert!(!row.to_string().contains("private context"));
        if i > 0 {
            assert_eq!(row["worker_changed"], i == 9);
            assert_eq!(row["source_changed"], i == 10);
        }
    }
    assert!(sends[9].body.len() > sends[0].body.len());
    assert_eq!(rows[9]["cached_input_tokens"], 0);
    assert!(rows[10]["cached_input_tokens"].is_null());
    verify_access_and_expiry(&f, &rows[0]).await;
}

async fn verify_access_and_expiry(f: &Control, first: &Value) {
    let rid: Uuid = serde_json::from_value(first["request_id"].clone()).unwrap();
    let aid: Uuid =
        sqlx::query_scalar("SELECT attempt_id FROM relay_hosted.text_requests WHERE id=$1")
            .bind(rid)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    let record = |attempt: Uuid| {
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.record_conversation_sample($1,$2,decode(repeat('12',32),'hex'),
                gen_random_uuid(),'responses','replay','gzip',1024,128,1024,1,2,3)",
        )
        .bind(rid)
        .bind(attempt)
        .fetch_one(&f.worker)
    };
    assert!(!record(Uuid::new_v4()).await.unwrap());
    assert!(record(aid).await.unwrap());
    assert_eq!(observed_turns(&f.admin, 11).await[0], *first);
    for relation in ["conversation_turns", "conversation_samples"] {
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT has_table_privilege(current_user,'relay_hosted.'||$1,'SELECT')",
            )
            .bind(relation)
            .fetch_one(&f.worker)
            .await
            .unwrap()
        );
    }
    sqlx::query("UPDATE relay_hosted.conversation_samples SET expires_at=now()-interval '1 second' WHERE request_id=$1")
        .bind(rid).execute(&f.admin).await.unwrap();
    assert_eq!(observed_turns(&f.admin, 10).await.len(), 10);
    sqlx::query("SELECT relay_hosted.prune_request_diagnostics()")
        .execute(&f.admin)
        .await
        .unwrap();
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.conversation_samples")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(retained, 10);
}
