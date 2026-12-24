use super::{Readiness, Stores};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header, uri::Authority},
    response::{IntoResponse, Response},
};
use std::{fmt::Write, net::IpAddr, sync::Arc, time::Duration};

pub(super) async fn scrape(State(state): State<Arc<Readiness>>, headers: HeaderMap) -> Response {
    if !loopback_host(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(slot) = state.slot() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ready = state.check(slot.clone()).await;
    let mut output = String::with_capacity(640);
    output.push_str("# TYPE relay_hosted_storage_ready gauge\n");
    writeln!(output, "relay_hosted_storage_ready {}", u8::from(ready)).unwrap();
    if let Stores::Text(_, budget) = &state.stores {
        budget.write_metrics(&mut output);
    }
    if ready
        && let Ok(Ok(stats)) =
            tokio::time::timeout(Duration::from_millis(250), collect(&state.stores)).await
    {
        output.push_str(&stats);
    }
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        output,
    )
        .into_response()
}

pub(crate) fn loopback_host(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<Authority>().ok())
        .is_some_and(|authority| {
            let host = authority.host();
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
}

async fn collect(stores: &Stores) -> Result<String, sqlx::Error> {
    let (pool, _slot) = match stores {
        Stores::Control(pool) => (pool, None),
        Stores::Text(_, probes) => (&probes.db.pool, Some(probes.db.slot().await)),
        Stores::Transfers(_) => return Ok(String::new()),
    };
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(
        "SET TRANSACTION READ ONLY; SET LOCAL statement_timeout='200ms'; SET LOCAL lock_timeout='100ms'",
    )
    .execute(&mut *tx)
    .await?;
    let mut output = String::from("# TYPE relay_hosted_job_state gauge\n");
    match stores {
        Stores::Control(_) => {
            let observations: Vec<(String, String)> =
                sqlx::query_as("SELECT * FROM relay_hosted.monitor_cleanup_jobs()")
                    .fetch_all(&mut *tx)
                    .await?;
            for (task, state) in observations {
                if matches!(
                    task.as_str(),
                    "usage_report_cleanup"
                        | "service_notice_cleanup"
                        | "checkout_quote_cleanup"
                        | "checkout_resume_cleanup"
                        | "request_diagnostic_cleanup"
                ) {
                    job(&mut output, &task, &state);
                }
            }
        }
        Stores::Text(_, probes) => {
            let (state, hold, terminal): (Option<String>, bool, bool) =
                sqlx::query_as("SELECT * FROM relay_hosted.monitor_text_settlement()")
                    .fetch_one(&mut *tx)
                    .await?;
            if let Some(state) = state {
                job(&mut output, "request_reconciliation", &state);
            }
            output.push_str("# TYPE relay_hosted_settlement_overdue gauge\n");
            for (stage, overdue) in [("hold", hold), ("terminal", terminal)] {
                writeln!(
                    output,
                    "relay_hosted_settlement_overdue{{stage=\"{stage}\"}} {}",
                    u8::from(overdue)
                )
                .unwrap();
            }
            let (outstanding, blocked, quarantined, oldest): (i64, i64, i64, i64) =
                sqlx::query_as("SELECT * FROM relay_hosted.monitor_text_recovery()")
                    .fetch_one(&mut *tx)
                    .await?;
            for (name, value) in [
                ("outstanding", outstanding),
                ("blocked", blocked),
                ("quarantined", quarantined),
                ("oldest_seconds", oldest),
            ] {
                writeln!(
                    output,
                    "# TYPE relay_hosted_recovery_{name} gauge\nrelay_hosted_recovery_{name} {value}"
                )
                .unwrap();
            }
            let (processed, retries) = probes.db.recovery.counters();
            for (name, value) in [("processed", processed), ("retries", retries)] {
                writeln!(
                    output,
                    "# TYPE relay_hosted_recovery_{name}_total counter\nrelay_hosted_recovery_{name}_total {value}"
                )
                .unwrap();
            }
        }
        Stores::Transfers(_) => unreachable!(),
    }
    tx.commit().await?;
    Ok(output)
}

fn job(output: &mut String, task: &str, state: &str) {
    if matches!(state, "succeeded" | "failed" | "stale" | "unobserved") {
        writeln!(
            output,
            "relay_hosted_job_state{{task=\"{task}\",state=\"{state}\"}} 1"
        )
        .unwrap();
    }
}
