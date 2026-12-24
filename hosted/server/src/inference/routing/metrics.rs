//! Per-worker, fixed-cardinality observations. No identifiers or per-request storage.
use super::Turn;
use std::{
    fmt::Write,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

const US: [u64; 16] = [
    100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000,
    1_000_000, 2_500_000, 10_000_000, 30_000_000,
];

#[derive(Default)]
pub(in crate::inference) struct Histogram {
    bins: [AtomicU64; US.len() + 1],
    micros: AtomicU64,
}

impl Histogram {
    pub(in crate::inference) fn start(&self) -> impl Drop + '_ {
        struct Timer<'a>(&'a Histogram, Instant);
        impl Drop for Timer<'_> {
            fn drop(&mut self) {
                self.0.observe(self.1.elapsed());
            }
        }
        Timer(self, Instant::now())
    }

    fn observe(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u128::from(u64::MAX)) as u64;
        self.micros.fetch_add(us, Relaxed);
        self.bins[US.partition_point(|&limit| limit < us)].fetch_add(1, Relaxed);
    }

    fn write(&self, output: &mut String, stage: &str) {
        let mut total = 0;
        let name = "relay_hosted_text_routing_seconds";
        for (i, bin) in self.bins.iter().enumerate() {
            total += bin.load(Relaxed);
            let le = US.get(i).map_or_else(
                || "+Inf".to_owned(),
                |&us| Duration::from_micros(us).as_secs_f64().to_string(),
            );
            writeln!(
                output,
                "{name}_bucket{{stage=\"{stage}\",le=\"{le}\"}} {total}"
            )
            .unwrap();
        }
        let sum = Duration::from_micros(self.micros.load(Relaxed)).as_secs_f64();
        writeln!(output, "{name}_sum{{stage=\"{stage}\"}} {sum}").unwrap();
        writeln!(output, "{name}_count{{stage=\"{stage}\"}} {total}").unwrap();
    }
}

#[derive(Default)]
pub(in crate::inference) struct Metrics {
    pub(in crate::inference) feature_check: Histogram,
    pub(in crate::inference) reservation: Histogram,
    pub(in crate::inference) reservation_checkout: Histogram,
    pub(in crate::inference) quote: Histogram,
    pub(in crate::inference) quote_checkout: Histogram,
    pub(in crate::inference) quote_decode: Histogram,
    pub(in crate::inference) selection: Histogram,
    pub(super) selection_wait: Histogram,
    pub(super) selection_locked: Histogram,
    pub(in crate::inference) claim: Histogram,
    pub(in crate::inference) claim_checkout: Histogram,
    pub(in crate::inference) terminal_capture: Histogram,
    pub(in crate::inference) terminal_checkout: Histogram,
    pub(in crate::inference) terminal_reconcile: Histogram,
    queue: Histogram,
    dispatch: Histogram,
    http_admission: Histogram,
    http_admission_active: Histogram,
    first_output: Histogram,
    setup_interruptions: AtomicU64,
    deferred: AtomicU64,
    preceded: AtomicU64,
    busy: AtomicU64,
    workspace_busy: AtomicU64,
    source_busy: AtomicU64,
    proxy_busy: AtomicU64,
    local_misses: AtomicU64,
    local_yields: AtomicU64,
    local_wakeups: AtomicU64,
    warm: AtomicU64,
    retained: AtomicU64,
    skipped: AtomicU64,
    comparisons: AtomicU64,
    changed: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    input: AtomicU64,
    cached: AtomicU64,
    rate_samples: AtomicU64,
    rate_zero: AtomicU64,
    five_hour: AtomicU64,
    seven_day: AtomicU64,
}

impl Metrics {
    /// Cumulative SQL samples only. A slow generation or waiting for an
    /// occupied supplier must not look like database contention.
    pub(in crate::inference) fn database_samples(&self) -> (u64, u64) {
        let mut total = 0;
        let mut slow = 0;
        for stage in [
            &self.reservation,
            &self.quote,
            &self.claim,
            &self.terminal_checkout,
        ] {
            for (i, bin) in stage.bins.iter().enumerate() {
                let n = bin.load(Relaxed);
                total += n;
                if i > 0 && US[i - 1] >= 100_000 {
                    slow += n;
                }
            }
        }
        (total, slow)
    }

    pub(super) fn deferred(&self) {
        self.deferred.fetch_add(1, Relaxed);
    }

    pub(super) fn occupied(&self, workspace: bool, items: &[super::Route]) {
        if workspace {
            self.workspace_busy.fetch_add(1, Relaxed);
        } else if !items.is_empty() && items.iter().all(|r| r.busy) {
            self.source_busy.fetch_add(1, Relaxed);
        }
    }

    pub(in crate::inference) fn proxy_busy(&self) {
        self.proxy_busy.fetch_add(1, Relaxed);
    }

    pub(in crate::inference) fn setup_interrupted(&self) {
        self.setup_interruptions.fetch_add(1, Relaxed);
    }

    pub(super) fn preceded(&self) {
        self.preceded.fetch_add(1, Relaxed);
    }

    pub(super) fn claim_busy(&self) {
        self.busy.fetch_add(1, Relaxed);
    }

    pub(super) fn local_miss(&self) {
        self.local_misses.fetch_add(1, Relaxed);
    }

    pub(super) fn local_yield(&self) {
        self.local_yields.fetch_add(1, Relaxed);
    }

    pub(super) fn local_wakeup(&self) {
        self.local_wakeups.fetch_add(1, Relaxed);
    }

    pub(super) fn rate_headers(
        &self,
        zero: Option<bool>,
        windows: zenith_relay_core::gateway::hosted::HostedUsageWindows,
    ) {
        if windows.five_hour {
            self.five_hour.fetch_add(1, Relaxed);
        }
        if windows.seven_day {
            self.seven_day.fetch_add(1, Relaxed);
        }
        if let Some(zero) = zero {
            self.rate_samples.fetch_add(1, Relaxed);
            self.rate_zero.fetch_add(u64::from(zero), Relaxed);
        }
    }

    pub(in crate::inference) fn hint_skipped(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }

    pub(super) fn compared(&self, changed: bool) {
        self.comparisons.fetch_add(1, Relaxed);
        self.changed.fetch_add(u64::from(changed), Relaxed);
    }

    pub(super) fn first_output(&self, duration: Duration) {
        self.first_output.observe(duration);
    }

    /// Only confirmed HTTP text claims. Subtract each request's own queue
    /// wait before bucketing; subtracting histogram percentiles is invalid.
    pub(in crate::inference) fn http_admitted(&self, elapsed: Duration, waited: Duration) {
        self.http_admission.observe(elapsed);
        self.http_admission_active
            .observe(elapsed.saturating_sub(waited));
    }

    pub(in crate::inference) fn dispatched(&self, turn: &Turn<'_>, retained: Option<bool>) {
        self.queue.observe(turn.waited);
        self.dispatch.observe(turn.dispatch_elapsed());
        if let Some(hit) = retained {
            self.warm.fetch_add(1, Relaxed);
            if hit {
                self.retained.fetch_add(1, Relaxed);
            }
        }
    }

    pub(in crate::inference) fn completed(&self, counts: Option<(i64, i64)>) {
        if let Some((input, reads)) = counts {
            self.input.fetch_add(input as u64, Relaxed);
            self.cached.fetch_add(reads as u64, Relaxed);
            let samples = if reads > 0 { &self.hits } else { &self.misses };
            samples.fetch_add(1, Relaxed);
        }
    }

    pub(in crate::inference) fn write_metrics(&self, output: &mut String) {
        if self.quote.bins.iter().all(|n| n.load(Relaxed) == 0) {
            return;
        }
        output.push_str("# TYPE relay_hosted_text_routing_seconds histogram\n");
        for (stage, histogram) in [
            ("feature_check", &self.feature_check),
            ("reservation", &self.reservation),
            ("reservation_checkout", &self.reservation_checkout),
            ("queue", &self.queue),
            ("quote", &self.quote),
            ("quote_checkout", &self.quote_checkout),
            ("quote_decode", &self.quote_decode),
            ("selection", &self.selection),
            ("selection_wait", &self.selection_wait),
            ("selection_locked", &self.selection_locked),
            ("claim", &self.claim),
            ("claim_checkout", &self.claim_checkout),
            ("terminal_capture", &self.terminal_capture),
            ("terminal_checkout", &self.terminal_checkout),
            ("terminal_reconcile", &self.terminal_reconcile),
            ("dispatch", &self.dispatch),
            ("http_admission", &self.http_admission),
            ("http_admission_active", &self.http_admission_active),
            ("first_output", &self.first_output),
        ] {
            histogram.write(output, stage);
        }
        for (suffix, counter) in [
            ("deferred_quotes", &self.deferred),
            ("sse_setup_interruptions", &self.setup_interruptions),
            ("preceded_quotes", &self.preceded),
            ("busy_claims", &self.busy),
            ("workspace_busy_quotes", &self.workspace_busy),
            ("source_busy_quotes", &self.source_busy),
            ("proxy_busy_claims", &self.proxy_busy),
            ("local_selection_misses", &self.local_misses),
            ("local_selection_yields", &self.local_yields),
            ("unstarted_lease_wakeups", &self.local_wakeups),
            ("affinity_eligible", &self.warm),
            ("affinity_retained", &self.retained),
            ("affinity_skipped", &self.skipped),
            ("work_comparisons", &self.comparisons),
            ("work_choice_changed", &self.changed),
            ("measured_cache_hits", &self.hits),
            ("measured_cache_misses", &self.misses),
            ("measured_input_tokens", &self.input),
            ("measured_cache_read_tokens", &self.cached),
            ("rate_header_samples", &self.rate_samples),
            ("rate_header_zero", &self.rate_zero),
            ("rate_header_5h", &self.five_hour),
            ("rate_header_7d", &self.seven_day),
        ] {
            let name = format!("relay_hosted_text_{suffix}_total");
            writeln!(
                output,
                "# TYPE {name} counter\n{name} {}",
                counter.load(Relaxed)
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_observes_only_database_stages() {
        let m = Metrics::default();
        m.http_admitted(Duration::from_secs(6), Duration::from_secs(5));
        m.first_output(Duration::from_secs(20));
        m.queue.observe(Duration::from_secs(5));
        m.dispatch.observe(Duration::from_secs(6));
        m.quote.observe(Duration::from_millis(100));
        m.claim.observe(Duration::from_millis(101));
        assert_eq!(m.database_samples(), (2, 1));
        assert_eq!(m.database_samples(), (2, 1));
    }

    #[test]
    fn http_admission_excludes_each_wait_before_bucketing() {
        let m = Metrics::default();
        for (elapsed, waited) in [(500, 480), (200, 10)] {
            m.http_admitted(
                Duration::from_millis(elapsed),
                Duration::from_millis(waited),
            );
        }
        let mut text = String::new();
        m.http_admission.write(&mut text, "http_admission");
        m.http_admission_active
            .write(&mut text, "http_admission_active");
        for line in [
            "routing_seconds_bucket{stage=\"http_admission\",le=\"0.25\"} 1",
            "routing_seconds_bucket{stage=\"http_admission_active\",le=\"0.025\"} 1",
            "routing_seconds_bucket{stage=\"http_admission_active\",le=\"0.25\"} 2",
            "routing_seconds_sum{stage=\"http_admission\"} 0.7",
            "routing_seconds_sum{stage=\"http_admission_active\"} 0.21",
        ] {
            assert!(text.lines().any(|s| s.ends_with(line)), "{line}");
        }
    }

    #[test]
    fn histogram_is_cumulative_and_missing_cache_evidence_is_not_a_miss() {
        let m = Metrics::default();
        m.quote.observe(Duration::from_micros(100));
        m.quote.observe(Duration::from_micros(101));
        m.quote.observe(Duration::from_secs(31));
        m.completed(None);
        m.completed(Some((100, 80)));
        m.completed(Some((200, 0)));
        use zenith_relay_core::gateway::hosted::HostedUsageWindows;
        m.rate_headers(
            None,
            HostedUsageWindows {
                five_hour: true,
                seven_day: true,
            },
        );
        m.rate_headers(Some(true), Default::default());
        m.rate_headers(
            Some(false),
            HostedUsageWindows {
                five_hour: false,
                seven_day: true,
            },
        );
        let mut text = String::new();
        m.write_metrics(&mut text);
        for line in [
            "routing_seconds_bucket{stage=\"quote\",le=\"0.0001\"} 1",
            "routing_seconds_bucket{stage=\"quote\",le=\"0.00025\"} 2",
            "routing_seconds_bucket{stage=\"quote\",le=\"+Inf\"} 3",
            "routing_seconds_count{stage=\"quote\"} 3",
            "measured_cache_hits_total 1",
            "measured_cache_misses_total 1",
            "measured_input_tokens_total 300",
            "measured_cache_read_tokens_total 80",
            "rate_header_samples_total 2",
            "rate_header_zero_total 1",
            "rate_header_5h_total 1",
            "rate_header_7d_total 2",
        ] {
            assert!(
                text.contains(&format!("relay_hosted_text_{line}\n")),
                "{line}"
            );
        }
    }
}
