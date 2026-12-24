//! Take one bounded, aggregate-only snapshot on failure, never on the timed path.
use super::*;

#[derive(Debug)]
pub(super) struct Rejection {
    pub n: usize,
    pub reason: client::Failure,
    pub start: Duration,
    pub lag: Duration,
    pub elapsed: Duration,
}

impl Rejection {
    pub(super) async fn report(&self, f: &Fixture, samples: &Samples) {
        let (a, b) = f.sends();
        eprintln!(
            "mixed failed index={} reason={:?} start_ms={} lag_us={} elapsed_us={} \
             completed={} peak_pending={} sends={:?} sql_idle={} sql_open={}",
            self.n,
            self.reason,
            self.start.as_millis(),
            self.lag.as_micros(),
            self.elapsed.as_micros(),
            samples.owners.len(),
            samples.peak_pending,
            (a - samples.initial_sends.0, b - samples.initial_sends.1),
            f.worker.num_idle(),
            f.worker.size(),
        );
        let waits: Vec<_> = [&f.a, &f.b]
            .into_iter()
            .flat_map(|s| s.provider.reply_waits.lock().unwrap().clone())
            .map(|(_, _, elapsed)| elapsed.as_micros())
            .collect();
        if !waits.is_empty() {
            eprintln!(
                "mixed observed_supplier_waits={} supplier_wait_p50_p95_p99_us={:?}",
                waits.len(),
                percentiles(waits)
            );
        }
        // The worker pool may be saturated. Use the fixture's observer
        // connection and never replace the original failure with a scrape error.
        let budget = Duration::from_secs(1);
        let (counts, gauges, ()) = tokio::join!(
            tokio::time::timeout(budget, permit_window(&f.admin)),
            tokio::time::timeout(budget, gauges(f)),
            self.report_handoff(f, budget)
        );
        eprintln!(
            "mixed permit_window={} metrics={:?}",
            counts.ok().and_then(Result::ok).unwrap_or(Value::Null),
            gauges.ok().and_then(Result::ok)
        );
    }

    async fn report_handoff(&self, f: &Fixture, budget: Duration) {
        if self.reason == client::Failure::Status(503) {
            let handoffs = sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM relay_hosted.text_requests r
                 JOIN relay_hosted.source_serving_changes b ON b.source_id=$1 AND b.revision=2
                 JOIN relay_hosted.source_serving_changes a ON a.source_id=$2 AND a.revision=1
                 WHERE r.basis='not_sent' AND r.accounting='released' AND r.charged=0
                   AND relay_hosted.text_supply_items(r)=ARRAY[$3::uuid]
                   AND b.action='resume' AND a.action='pause'
                   AND r.started_at<=b.changed_at AND b.changed_at<=a.changed_at
                   AND a.changed_at<=r.closed_at",
            )
            .bind(f.b.id)
            .bind(f.a.id)
            .bind(f.a.item)
            .fetch_one(&f.admin);
            let count = tokio::time::timeout(budget, handoffs).await;
            eprintln!(
                "mixed released_across_handoff={:?}",
                count.ok().and_then(Result::ok)
            );
        }
    }
}

async fn gauges(f: &Fixture) -> reqwest::Result<Vec<(&'static str, u64)>> {
    let text = worker_metrics_cases::get_metrics(f, &f.server.url)
        .await?
        .error_for_status()?
        .text()
        .await?;
    for line in text.lines().filter(|line| {
        line.starts_with("relay_hosted_text_refused_total{") && !line.ends_with(" 0")
    }) {
        eprintln!("mixed {line}");
    }
    for stage in [
        "reservation",
        "reservation_checkout",
        "quote",
        "quote_checkout",
        "selection",
        "claim",
        "claim_checkout",
        "terminal_capture",
        "terminal_checkout",
        "terminal_reconcile",
        "queue",
        "dispatch",
        "http_admission",
        "http_admission_active",
        "first_output",
    ] {
        if let Some((count, seconds)) = routing_histograms::totals(&text, stage) {
            eprintln!(
                "mixed stage={stage} samples={count} total_ms={:.3}",
                seconds * 1000.0
            );
        }
    }
    Ok([
        "disk_used_percent",
        "text_requests_active",
        "text_request_limit",
        "text_working",
        "text_waiting",
        "text_queue_credit",
        "text_workspace_busy_quotes_total",
        "text_source_busy_quotes_total",
        "text_proxy_busy_claims_total",
        "text_deferred_quotes_total",
        "text_preceded_quotes_total",
        "text_busy_claims_total",
        "text_local_selection_misses_total",
        "text_local_selection_yields_total",
        "text_unstarted_lease_wakeups_total",
        "recovery_outstanding",
        "recovery_oldest_seconds",
    ]
    .into_iter()
    .filter_map(|name| {
        let prefix = format!("relay_hosted_{name} ");
        let value = text.lines().find_map(|line| line.strip_prefix(&prefix))?;
        Some((name, value.parse().ok()?))
    })
    .collect())
}
