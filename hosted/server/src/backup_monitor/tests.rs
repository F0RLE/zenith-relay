use super::{repository::*, *};
use serde_json::{Value, json};

const STANZA: &str = "fixture";
const LABEL: &str = "20261122-110000F";
const TIMELINE: &str = "00000001";
const WAL: &str = "000000010000000000000042";

fn stanza(db: &Primary, now: u64) -> Value {
    json!({
        "name": STANZA, "status": {"code": 0},
        "repo": [{"key": 3, "status": {"code": 0}}],
        "db": [
            {"id": 1, "repo-key": 3, "system-id": 23, "version": "17"},
            {"id": 2, "repo-key": 3, "system-id": db.system_id.cast_unsigned(), "version": db.version.to_string()}
        ],
        "archive": [
            {"id": "17-1", "database": {"id": 1, "repo-key": 3}},
            {"id": format!("{}-9", db.version), "database": {"id": 2, "repo-key": 3}}
        ],
        "backup": [{
            "label": LABEL, "database": {"id": 2, "repo-key": 3}, "error": false,
            "archive": {"start": db.wal_file, "stop": db.wal_file},
            "timestamp": {"start": now - 20, "stop": now - 10},
        }]
    })
}

fn pg() -> Primary {
    Primary {
        system_id: i64::MIN + 53,
        version: 18,
        timeline: TIMELINE.to_owned(),
        wal_file: Some(WAL.to_owned()),
        wal_at: Some(5_000),
        oldest_pending: None,
    }
}

fn info(stanza: Value, pg: &Primary) -> Option<Info> {
    select_info(
        serde_json::from_value(json!([stanza])).unwrap(),
        STANZA,
        3,
        pg,
    )
}

#[test]
fn evidence_is_bound_to_the_selected_repository_and_current_database_history() {
    let pg = pg();
    let correct = stanza(&pg, 5_000);
    let result = info(correct.clone(), &pg).unwrap();
    assert_eq!(result.archive_id(), "18-9");
    assert_eq!(result.backup(5_000, TIMELINE), Some((LABEL, 4_990)));
    for (path, value) in [
        ("/name", json!("wrong-stanza")),
        ("/status/code", json!(99)),
        ("/repo/0/key", json!(1)),
        ("/repo/0/status/code", json!(3)),
        ("/db/1/system-id", json!(1)),
        ("/db/1/version", json!("17")),
        ("/archive/1/id", json!("18-../foreign")),
        ("/archive/1/database/repo-key", json!(1)),
    ] {
        let mut unrelated = correct.clone();
        *unrelated.pointer_mut(path).unwrap() = value;
        assert!(info(unrelated, &pg).is_none(), "{path}");
    }
    let mut superseded = correct.clone();
    superseded["db"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": 9, "repo-key": 3, "system-id": 45, "version": "18"}));
    assert!(info(superseded, &pg).is_none());
    let mut no_backup = correct;
    no_backup["status"]["code"] = json!(2);
    no_backup["repo"][0]["status"]["code"] = json!(2);
    let result = info(no_backup, &pg).unwrap();
    assert_eq!(result.archive_id(), "18-9");
    assert!(result.backup(5_000, TIMELINE).is_none());
}

#[test]
fn only_completed_successes_on_the_active_timeline_count() {
    let pg = pg();
    let mut fixture = stanza(&pg, 5_000);
    let good = fixture["backup"][0].clone();
    for (path, value) in [
        ("/database/id", json!(1)),
        ("/timestamp/stop", json!(5_001)),
        ("/timestamp/start", json!(4_991)),
        ("/timestamp/start", json!(0)),
        ("/error", Value::Null),
        ("/error", json!(true)),
        ("/label", json!("../backup")),
        ("/archive/stop", Value::Null),
        ("/archive/stop", json!("000000020000000000000042")),
        ("/archive/stop", json!("000000010000000000000041")),
    ] {
        let mut rejected = good.clone();
        *rejected.pointer_mut(path).unwrap() = value;
        fixture["backup"] = json!([rejected]);
        assert!(
            info(fixture.clone(), &pg)
                .unwrap()
                .backup(5_000, TIMELINE)
                .is_none(),
            "{path}"
        );
    }
    let mut newer = good.clone();
    newer["label"] = json!("20261122-110000F_20261122-130000I");
    newer["timestamp"]["stop"] = json!(4_995);
    fixture["backup"] = json!([newer, good]);
    assert_eq!(
        info(fixture, &pg).unwrap().backup(5_000, TIMELINE),
        Some(("20261122-110000F_20261122-130000I", 4_995))
    );
}

#[test]
fn repository_listing_requires_the_exact_nonempty_wal_object() {
    assert!(on_timeline(WAL, TIMELINE));
    assert!(!on_timeline("00000001000000000000004z", TIMELINE));
    assert!(!on_timeline("000000020000000000000042", TIMELINE));
    let key = format!("{WAL}-{}.zst", "c".repeat(40));
    let other = format!("000000010000000000000043-{}.zst", "c".repeat(40));
    let file = json!({"type": "file", "size": 123, "time": 4995});
    let result = |value: Value| segment_time(&serde_json::from_value(value).unwrap(), WAL);
    assert_eq!(result(json!({key.clone(): file})), Some(4_995));
    assert_eq!(result(json!({other: file})), None);
    assert_eq!(result(json!({format!("{WAL}.partial"): file})), None);
    assert_eq!(result(json!({key.clone(): {"type": "path"}})), None);
    assert_eq!(
        result(json!({key.clone(): {"type": "file", "size": 0, "time": 4995}})),
        None
    );
    assert_eq!(
        result(json!({key: file, format!("{WAL}-{}.gz", "a".repeat(40)): file})),
        None
    );
    assert_eq!(epoch(-1, 5_000), None);
    assert_eq!(epoch(0, 5_000), None);
    assert_eq!(epoch(5_001, 5_000), None);
}

#[tokio::test]
async fn private_scrape_omits_unknown_and_stale_values() {
    let (send, receive) = watch::channel(None);
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "relay.example.invalid".parse().unwrap());
    assert_eq!(
        scrape(State(receive.clone()), headers.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    headers.insert(header::HOST, "127.0.0.1:1446".parse().unwrap());
    let body = |response: Response| async move {
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap()
    };
    assert!(
        body(scrape(State(receive.clone()), headers.clone()).await)
            .await
            .is_empty()
    );
    send.send_replace(Some(Snapshot {
        observed: time::Instant::now(),
        delivery: Delivery {
            backup_at: Some(4_992),
            wal_at: None,
            oldest_pending: Some(0),
        },
    }));
    let bytes = body(scrape(State(receive.clone()), headers.clone()).await).await;
    assert_eq!(
        bytes.as_ref(),
        b"# TYPE relay_hosted_backup_completed_timestamp_seconds gauge\n\
          relay_hosted_backup_completed_timestamp_seconds 4992\n\
          # TYPE relay_hosted_wal_oldest_pending_timestamp_seconds gauge\n\
          relay_hosted_wal_oldest_pending_timestamp_seconds 0\n"
    );
    let mut stale = send.borrow().as_ref().unwrap().observed;
    stale -= MAX_AGE;
    send.send_replace(Some(Snapshot {
        observed: stale,
        delivery: Delivery {
            backup_at: Some(4_990),
            ..Delivery::default()
        },
    }));
    assert!(body(scrape(State(receive), headers).await).await.is_empty());
}

mod postgres;
