#[allow(dead_code)]
#[path = "support/cluster.rs"]
mod cluster;
#[allow(dead_code)]
mod fixture_files;
#[path = "support/prerelease_migrations.rs"]
mod prerelease;

use cluster::Cluster;
use serde_json::Value;
use sqlx::{PgPool, migrate::Migrator};
use std::{
    collections::BTreeMap,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use uuid::Uuid;

const ORIGIN: &str = "https://relay-baseline.invalid";
const MIGRATOR: &str = "fixture_migrator";

fn postgres_command(cluster: &Cluster, program: &str, database: &str) -> Command {
    let bin = std::env::var_os("RELAY_TEST_PG_BIN").unwrap();
    let mut command = Command::new(Path::new(&bin).join(program));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().to_ascii_uppercase().starts_with("PG") {
            command.env_remove(key);
        }
    }
    command
        .args([
            "-h",
            "127.0.0.1",
            "-p",
            &cluster.pg_port.to_string(),
            "-U",
            "fixture_boot",
            "-d",
            database,
            "--no-password",
        ])
        .env("PGPASSWORD", &cluster.password)
        .env("PGSSLMODE", "disable")
        .env("PGCONNECT_TIMEOUT", "5");
    command
}

fn schema_dump(cluster: &Cluster, database: &str) -> String {
    let dump = postgres_command(cluster, "pg_dump", database)
        .args([
            "--schema=relay_hosted",
            "--exclude-table=relay_hosted._sqlx_migrations",
            "--schema-only",
        ])
        .output()
        .unwrap();
    assert!(
        dump.status.success(),
        "pg_dump failed: {}",
        String::from_utf8_lossy(&dump.stderr)
    );
    String::from_utf8(dump.stdout).unwrap()
}

fn restore_schema(cluster: &Cluster, database: &str, schema: &str) {
    let mut restore = postgres_command(cluster, "psql", database)
        .args(["-X", "-q", "-v", "ON_ERROR_STOP=1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    restore
        .stdin
        .take()
        .unwrap()
        .write_all(schema.as_bytes())
        .unwrap();
    assert!(
        restore.wait().unwrap().success(),
        "restore reference schema"
    );
}

fn schema_lines(dump: &str) -> Vec<&str> {
    dump.lines()
        .filter(|line| !line.starts_with("\\restrict ") && !line.starts_with("\\unrestrict "))
        .collect()
}

async fn seeded_rows(pool: &PgPool) -> BTreeMap<String, Vec<Value>> {
    let tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT relname::text, quote_ident(relname) FROM pg_class
         WHERE relnamespace='relay_hosted'::regnamespace AND relkind='r'
         AND relname <> '_sqlx_migrations'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut data = BTreeMap::new();
    for (name, quoted) in tables {
        let mut rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT to_jsonb(t) FROM relay_hosted.{quoted} t"
        )))
        .fetch_all(pool)
        .await
        .unwrap();
        if rows.is_empty() {
            continue;
        }
        let generated = match name.as_str() {
            "installations" => &["id", "created_at"][..],
            "service_control" => &["installation_id", "changed_at"],
            "model_display_layout" => &["installation_id"],
            "ledger_accounts" => &["id"],
            "referral_program" => &["starts_at"],
            _ => &[],
        };
        for row in &mut rows {
            for key in generated {
                assert!(
                    row.as_object_mut()
                        .unwrap()
                        .remove(*key)
                        .unwrap()
                        .is_string()
                );
            }
        }
        rows.sort_by_cached_key(Value::to_string);
        data.insert(name, rows);
    }
    data
}

async fn install(pool: &PgPool, migrations: Migrator, version: i64) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    let started: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "SELECT set_config('relay_hosted.initial_public_origin',$1,false),
                set_config('search_path','pg_catalog',false)",
    )
    .bind(ORIGIN)
    .execute(&mut *conn)
    .await
    .unwrap();
    migrations.run_to(version, &mut *conn).await.unwrap();
    let (id, seeded): (Uuid, bool) = sqlx::query_as(
        "SELECT i.id, i.public_origin=$1 AND s.mode='setup' AND i.setup_state='unclaimed'
          AND i.created_at BETWEEN $2::text::timestamptz AND clock_timestamp()
          AND s.changed_at BETWEEN i.created_at AND clock_timestamp()
          AND p.starts_at BETWEEN i.created_at AND clock_timestamp()
          FROM relay_hosted.installations i
          JOIN relay_hosted.service_control s ON s.installation_id=i.id
          JOIN relay_hosted.model_display_layout l ON l.installation_id=i.id
          CROSS JOIN relay_hosted.referral_program p",
    )
    .bind(ORIGIN)
    .bind(started)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert!(seeded);
    assert!(!id.is_nil());
    id
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL with pg_dump and psql"]
async fn first_schema_matches_prerelease_schema_and_seed_data() {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster.create_logins(&admin, &[MIGRATOR]).await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("CREATE DATABASE fixture_prerelease")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("CREATE DATABASE fixture_reference")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("GRANT CREATE ON DATABASE fixture_prerelease TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let dsn = cluster.dsn(MIGRATOR);
    let previous = PgPool::connect(&dsn.replace("/postgres?", "/fixture_prerelease?"))
        .await
        .unwrap();
    let baseline = PgPool::connect(&dsn).await.unwrap();
    let archive = prerelease::migrations();
    let last = archive.iter().last().unwrap().version;
    let mut current = sqlx::migrate!("./migrations");
    current.create_schema("relay_hosted");
    current.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    // Compare release baseline only; bootstrap exercises the real runner to current head.
    assert_ne!(
        install(&previous, archive, last).await,
        install(&baseline, current, 1).await
    );
    // Restore the archived DDL once too, so both dumps reflect the same parser
    // normalization (e.g. flattening nested AND expressions).
    let archived = schema_dump(&cluster, "fixture_prerelease");
    restore_schema(&cluster, "fixture_reference", &archived);
    let expected = schema_dump(&cluster, "fixture_reference");
    let actual = schema_dump(&cluster, "postgres");
    let (expected, actual) = (schema_lines(&expected), schema_lines(&actual));
    for (index, (expected, actual)) in expected.iter().zip(&actual).enumerate() {
        assert_eq!(actual, expected, "schema dump line {}", index + 1);
    }
    assert_eq!(expected.len(), actual.len(), "schema dump line count");
    let expected = seeded_rows(&previous).await;
    let actual = seeded_rows(&baseline).await;
    assert!(
        actual.keys().eq(expected.keys()),
        "tables with initial rows differ"
    );
    for (table, expected) in expected {
        let actual = &actual[&table];
        assert_eq!(actual.len(), expected.len(), "{table} seed row count");
        for (actual, expected) in actual.iter().zip(&expected) {
            assert_eq!(actual, expected, "{table} seed row");
        }
    }
}
