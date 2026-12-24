//! A trained API source for another model must not change an account quote.
use super::*;
use workspace_dispatch_cases::preset_api_width;

pub(super) async fn unrelated(f: &Fixture, probe: &mut Probe, case: &Case<'_>, warm: &Value) {
    preset_api_width(f, 2).await;
    let items = probe.measure(f, case).await;
    assert!(&items == warm, "unrelated window changed account routes");

    // Keep tracking off the timed connection and exclude the claim.
    let mut conn = PgConnection::connect_with(&f.admin.connect_options())
        .await
        .unwrap();
    let mut tx = conn.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL track_functions='all'; SET LOCAL ROLE route_worker")
        .execute(&mut *tx)
        .await
        .unwrap();
    let row = quote(&mut tx, &f.origin, case.hold, false, None).await;
    let choices: Value = row.get(0);
    let size = case.routes.len();
    assert!(&choices["items"] == warm);
    let functions = function_timings(&mut tx).await;
    tx.rollback().await.unwrap();
    let calls = |name: &str| {
        functions
            .iter()
            .filter(|r| r.0 == name)
            .map(|r| r.1)
            .sum::<i64>()
    };
    assert_eq!(calls("text_quote_item"), size as i64);
    let lookups = calls("text_api_slots");
    println!("selection unrelated_window size={size} api_lookups={lookups}");
    assert_eq!(lookups, 0);
    preset_api_width(f, 1).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn ranked_quote_uses_only_current_matching_api_widths() {
    let f = Fixture::new().await;
    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    let expected = hold.projection(&f.worker).await;
    let mut conn = f.worker.acquire().await.unwrap();
    preset_api_width(&f, 2).await;
    for width in [2, 1] {
        if width == 1 {
            sqlx::query(
                "UPDATE relay_hosted.text_api_windows
                 SET provider_revision=provider_revision+1 WHERE source_id=$1",
            )
            .bind(f.b.id)
            .execute(&f.admin)
            .await
            .unwrap();
        }
        for affinity in [None, Some([0x51; 32].as_slice())] {
            let mut data: Value = quote(&mut conn, &f.origin, &hold, false, affinity)
                .await
                .get(0);
            assert!(data["rank_us"].is_i64());
            let items = data["items"].as_array_mut().unwrap();
            assert_eq!(items.len(), 2);
            let mut found = false;
            for item in items {
                let matching = item["source"] == f.b.id.to_string();
                found |= matching;
                let slots = item.as_object_mut().unwrap().remove("api_slots");
                assert_eq!(slots, matching.then_some(json!(width)));
            }
            assert!(found && data["items"] == expected["items"]);
        }
    }
    drop(conn);
    assert_eq!(hold.finish(&f.worker, "not_sent").await, "released");
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
    assert_eq!(f.sends(), (0, 0));
}
