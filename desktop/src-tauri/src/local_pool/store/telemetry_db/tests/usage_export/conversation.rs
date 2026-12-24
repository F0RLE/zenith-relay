use super::*;

#[test]
fn conversation_turns_survive_reopen_without_exporting_stable_identifiers() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("usage.sqlite");
    let tag = "da".repeat(32);
    let record = |db: &TelemetryDb, turn: u16, attempt: u16, rotated: bool| {
        let mut event = aggregate_test_event(&format!("turn-{turn}"), attempt, 100, 0, None, 1);
        event.account_id = Some(if rotated { "B" } else { "A" }.into());
        event.cache_write_input_tokens = None;
        event.cached_input_tokens = (turn > 1).then_some(0);
        event.ttft_ms = Some(33);
        let gzip = turn == 10;
        let bytes = u64::from(turn) * 100;
        event.routing = Some(
            serde_json::from_value(json!({
                "reason":"only_eligible","eligibleCandidates":1,"inFlightBefore":0,
                "dispatchesBefore":0,"transport":{
                    "mode":"native","upstream":"http","conversationTag":tag,
                    "processEpoch":if turn <= 10 {"first-process"} else {"second-process"},
                    "requestPreparation":{"nativeReplay":turn==11},
                    "requestPayload":{
                        "mode":if turn==2 {"continuation"} else {"full"},
                        "jsonBytes":bytes,"bodyBytes":if gzip {90} else {bytes},
                        "plainRetryBytes":gzip.then_some(bytes),
                        "contentEncoding":if gzip {"gzip"} else {"identity"}
                    }
                }
            }))
            .unwrap(),
        );
        db.record(&event).unwrap();
    };
    {
        let db = TelemetryDb::open(&path).unwrap();
        for turn in 1..=10 {
            record(&db, turn, 1, false);
        }
    }
    let db = TelemetryDb::open(&path).unwrap();
    record(&db, 11, 1, false);
    record(&db, 11, 2, true);
    record(&db, 11, 2, true); // A correction must not create another turn or send.
    let rows: Vec<Value> = db
        .lock_connection()
        .unwrap()
        .prepare(
            "SELECT json_array(observed_turn,delivery,uncompressed_bytes,total_body_bytes,
                physical_sends,cached_input_tokens,cache_write_tokens,first_token_ms,
                source_changed,worker_changed) FROM conversation_turns ORDER BY observed_turn,attempt",
        )
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
        .collect();
    assert_eq!(rows.len(), 12);
    assert_eq!(
        rows[0],
        json!([1, "full", 100, 100, 1, null, null, 33, null, null])
    );
    assert_eq!(rows[1][1], "delta");
    assert_eq!(
        rows[9],
        json!([10, "full", 1000, 1090, 2, 0, null, 33, 0, 0])
    );
    assert_eq!(
        rows[10],
        json!([11, "replay", 1100, 1100, 1, 0, null, 33, 0, 1])
    );
    assert_eq!(
        rows[11],
        json!([11, "replay", 1100, 1100, 1, 0, null, 33, 1, 0])
    );
    let export = exported(&db, &UsageQuery::default());
    assert_eq!(export["requests"].as_array().unwrap().len(), 11);
    for report in [export, db.request_diagnostics("turn-11").unwrap()] {
        let text = report.to_string();
        assert!(!text.contains(&tag));
        assert!(!text.contains("processEpoch") && !text.contains("second-process"));
    }
}
