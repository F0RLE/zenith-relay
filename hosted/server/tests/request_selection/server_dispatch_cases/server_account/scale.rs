//! Vary one dimension at a time on the same 1,000 physical accounts.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Profile {
    pub sample: usize,
    pub models: usize,
    traffic: Traffic,
}

#[derive(Clone, Copy, PartialEq)]
enum Traffic {
    Json,
    Tools,
    Mixed,
}

pub(super) const PROBE: Profile = Profile {
    sample: 0,
    models: 1,
    traffic: Traffic::Json,
};

#[cfg(feature = "statement-metrics-tests")]
pub(super) const HOT: Profile = Profile {
    sample: 100,
    ..PROBE
};

#[cfg(feature = "statement-metrics-tests")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn large_pool_uniform_models() {
    scale_control(Profile { models: 10, ..HOT }).await;
}

#[cfg(feature = "statement-metrics-tests")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn large_pool_function_tools() {
    scale_control(Profile {
        traffic: Traffic::Tools,
        ..HOT
    })
    .await;
}

#[cfg(feature = "statement-metrics-tests")]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn large_pool_mixed_transport() {
    scale_control(Profile {
        traffic: Traffic::Mixed,
        ..HOT
    })
    .await;
}

impl Profile {
    pub fn tools(self) -> bool {
        self.traffic == Traffic::Tools
    }

    pub fn streaming(self, n: usize) -> bool {
        // Warm both transports before counting the 80 SSE and 20 JSON turns.
        self.traffic == Traffic::Mixed && !(n / self.models).is_multiple_of(5)
    }

    pub fn expected_streams(self) -> usize {
        if self.traffic == Traffic::Mixed {
            self.sample * 4 / 5
        } else {
            0
        }
    }

    pub fn model(self, n: usize) -> String {
        format!("scale-{}", 1 + n % self.models)
    }

    pub async fn publish(self, f: &Fixture, reader: &PgPool) {
        if self.tools() {
            assert_eq!(self.models, 1);
            sqlx::query("SELECT relay_hosted.refresh_local_account_catalog($1,$2)")
                .bind(SITE)
                .bind(json!([{"model":self.model(0),"publisher":"fixture","http_features":["function_tools"]}]))
                .execute(reader)
                .await
                .unwrap();
        }
        // Drain the unrelated offer first. Warm and verify each publication
        // separately: the optional job queue and cache have bounded slots.
        let maintain =
            || sqlx::query("SELECT relay_hosted.purge_text_route_hints()").execute(&f.worker);
        maintain().await.unwrap();
        for n in 0..self.models {
            let item = sqlx::query_scalar(
                "SELECT item FROM relay_hosted.text_route_heads WHERE model=$1 ORDER BY item LIMIT 1",
            )
            .bind(self.model(n))
            .fetch_one(&f.admin)
            .await
            .unwrap();
            let offer = publish(&f.admin, item, 1, None).await;
            maintain().await.unwrap();
            let (prepared, holds): (bool, i64) = sqlx::query_as(
                "SELECT EXISTS(SELECT FROM relay_hosted.text_supply_cache c
                    JOIN relay_hosted.text_supply_sets s ON s.id=c.snapshot
                    WHERE c.offer_id=$1 AND cardinality(s.items)=1000
                      AND c.valid_until<=c.valid_from+interval '15 seconds'),
                (SELECT count(*) FROM relay_hosted.text_requests)",
            )
            .bind(offer)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            assert_eq!((prepared, holds), (true, 0));
        }
    }
}

pub(super) fn stream(model: &str) -> Vec<u8> {
    text_stream_fixture::completed_stream(model, text_stream_fixture::usage(1000, 0, 100))
}

// Use the actual call returned by the first turn. A missing call, repeated
// call, lost result or plain-text substitution must fail the tools control.
pub(super) fn tool_turn(model: &str, previous: Option<Value>) -> Value {
    let mut input = vec![json!({"role":"user","content":"x".repeat(1000)})];
    if let Some(call) = previous {
        let result = json!({"type":"function_call_output","call_id":call["call_id"],"output":"OK"});
        input.extend([call, result]);
    }
    json!({"model":model,"input":input,"max_output_tokens":100,
        "tools":[{"type":"function","name":"lookup"}]})
}

pub(super) fn tool_reply(request: &Value, n: usize, reply: &mut Value) {
    let input = request["input"].as_array().unwrap();
    assert_eq!(request["tools"][0]["name"], "lookup");
    assert_eq!(input[0]["content"], "x".repeat(1000));
    let id = format!("call_{}", n / 2);
    if n.is_multiple_of(2) {
        assert_eq!(input.len(), 1);
        reply["output"] = json!([{"type":"function_call","name":"lookup","arguments":"{}",
            "status":"completed","id":format!("fc_{n}"),"call_id":id}]);
    } else {
        assert_eq!(input.len(), 3);
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[1]["call_id"], id);
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], id);
        assert_eq!(input[2]["output"], "OK");
    }
}
