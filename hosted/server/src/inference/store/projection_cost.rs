//! Compare packing before and after account quote construction.
//! No production decoder or admission decision depends on this experiment.
use super::super::account_rotation::Policy;
use super::Route;
use crate::{db, test_cluster::Cluster};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use std::{hint::black_box, time::Instant};
use uuid::Uuid;

type Identity = (Uuid, Uuid, Uuid);
type AccountRow = (Uuid, Uuid, Uuid, u32, Policy);

#[derive(Deserialize)]
struct Packed<T, I> {
    full: Vec<T>,
    ids: Vec<Option<I>>,
}

fn identity(row: &Route) -> Identity {
    (
        row.item,
        row.supplier.source,
        row.account.as_ref().unwrap().physical,
    )
}

fn decode(body: &str, packed: bool, early: bool) -> Vec<Identity> {
    if !packed {
        let rows: Vec<Route> = serde_json::from_str(body).unwrap();
        return rows.iter().map(identity).collect();
    }
    if early {
        let rows: Packed<Route, AccountRow> = serde_json::from_str(body).unwrap();
        return collect(rows, |(item, source, physical, _, _)| {
            (item, source, physical)
        });
    }
    collect(serde_json::from_str(body).unwrap(), |id| id)
}

fn collect<I>(rows: Packed<Route, I>, unpack: impl Fn(I) -> Identity) -> Vec<Identity> {
    let mut full = rows.full.iter();
    let ids = rows
        .ids
        .into_iter()
        .map(|id| {
            id.map(&unpack)
                .unwrap_or_else(|| identity(full.next().unwrap()))
        })
        .collect();
    assert!(full.next().is_none());
    ids
}

// Verify every field, including omitted keys vs JSON null, outside the timer.
fn verify(original: &Value, packed: &str, copies: usize, early: bool) {
    let rows: Packed<Value, Vec<Value>> = serde_json::from_str(packed).unwrap();
    assert_eq!(rows.ids.iter().flatten().count(), copies);
    let template = &rows.full[0];
    let mut full = rows.full.iter();
    let restored: Vec<_> = rows
        .ids
        .into_iter()
        .map(|id| match id {
            None => full.next().unwrap().clone(),
            Some(mut fields) => {
                assert_eq!(fields.len(), if early { 5 } else { 3 });
                let mut row = template.clone();
                if early {
                    row["account"] = fields.pop().unwrap();
                    row["account"]["occupied"] = fields.pop().unwrap();
                }
                row["account"]["physical"] = fields.pop().unwrap();
                row["source"] = fields.pop().unwrap();
                row["item"] = fields.pop().unwrap();
                row
            }
        })
        .collect();
    assert!(full.next().is_none());
    assert!(&Value::Array(restored) == original);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn account_quote_packing() {
    measure(
        false,
        &[(1, 0, 0), (1000, 0, 999), (1000, 1, 499), (1000, 2, 0)],
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn account_quote_before_aggregation() {
    measure(
        true,
        &[
            (1, 0, 0),
            (1000, 0, 999),
            (1000, 1, 999),
            (1000, 2, 999),
            (1000, 3, 499),
            (1000, 4, 0),
        ],
    )
    .await;
}

async fn measure(early: bool, cases: &[(i32, i32, usize)]) {
    let cluster = Cluster::new();
    let pool = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&pool, "https://relay.example").await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(include_str!("projection_cost.sql"))
        .execute(&mut *conn)
        .await
        .unwrap();
    for &(size, variation, copies) in cases {
        sqlx::query("SELECT pg_temp.seed_routes($1,$2)")
            .bind(size)
            .bind(variation)
            .execute(&mut *conn)
            .await
            .unwrap();
        let items: Value = sqlx::query_scalar("SELECT pg_temp.sample_items()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let expected = decode(&items.to_string(), false, early);
        assert_eq!(expected.len(), size as usize);
        let mut times = [[(0, 0); 9]; 2];
        for trial in 0..=times[0].len() {
            for packed in [trial % 2 == 1, trial % 2 == 0] {
                let query = if early {
                    sqlx::query_as("SELECT body,elapsed_us FROM pg_temp.early_project($1)")
                } else {
                    sqlx::query_as("SELECT body,elapsed_us FROM pg_temp.project($1,$2)")
                        .bind(&items)
                };
                let (body, sql_us): (String, i64) =
                    query.bind(packed).fetch_one(&mut *conn).await.unwrap();
                let start = Instant::now();
                let ids = black_box(decode(&body, packed, early));
                let rust_us = start.elapsed().as_micros();
                assert!(ids == expected);
                if trial == 0 {
                    if packed {
                        verify(&items, &body, copies, early);
                    } else {
                        assert!(serde_json::from_str::<Value>(&body).unwrap() == items);
                    }
                    println!(
                        "projection early={early} size={size} variation={variation} packed={packed} bytes={}",
                        body.len()
                    );
                } else {
                    times[usize::from(packed)][trial - 1] = (sql_us, rust_us);
                }
            }
        }
        for (packed, samples) in [false, true].into_iter().zip(times) {
            let mut sql = samples.map(|s| s.0);
            let mut rust = samples.map(|s| s.1);
            sql.sort_unstable();
            rust.sort_unstable();
            println!(
                "projection early={early} size={size} variation={variation} packed={packed} \
                 sql_median_us={} decode_median_us={}",
                sql[sql.len() / 2],
                rust[rust.len() / 2]
            );
        }
    }
}
