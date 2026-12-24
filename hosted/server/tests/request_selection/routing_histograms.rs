//! Combine cumulative buckets, never averages of per-worker percentiles.
const METRIC: &str = "relay_hosted_text_routing_seconds";

pub(super) fn totals(text: &str, stage: &str) -> Option<(usize, f64)> {
    let sample = |kind| {
        let key = format!("{METRIC}_{kind}{{stage=\"{stage}\"}} ");
        text.lines().find_map(|s| s.strip_prefix(&key))
    };
    Some((sample("count")?.parse().ok()?, sample("sum")?.parse().ok()?))
}

struct Stage<'a> {
    buckets: Vec<(&'a str, usize)>,
    count: usize,
    seconds: f64,
}

impl<'a> Stage<'a> {
    fn read(text: &'a str, stage: &str) -> Self {
        let prefix = format!("{METRIC}_bucket{{stage=\"{stage}\",le=\"");
        let mut cumulative = 0;
        let buckets: Vec<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix(&prefix))
            .map(|sample| {
                let (limit, count) = sample.split_once("\"} ").unwrap();
                let count: usize = count.parse().unwrap();
                assert!(count >= cumulative, "non-cumulative {stage} histogram");
                cumulative = count;
                (limit, count)
            })
            .collect();
        let (count, seconds) = totals(text, stage).unwrap();
        assert_eq!(buckets.last(), Some(&("+Inf", count)));
        Self {
            buckets,
            count,
            seconds,
        }
    }

    fn merge(&mut self, other: Self) {
        assert_eq!(self.buckets.len(), other.buckets.len());
        for ((limit, count), (bound, n)) in self.buckets.iter_mut().zip(other.buckets) {
            assert_eq!(*limit, bound);
            *count += n;
        }
        self.count += other.count;
        self.seconds += other.seconds;
    }

    fn bounds(&self) -> [&'a str; 3] {
        assert!(self.count > 0);
        [50, 95, 99].map(|p| {
            let rank = (self.count * p).div_ceil(100);
            self.buckets.iter().find(|(_, n)| *n >= rank).unwrap().0
        })
    }
}

pub(super) fn percentiles<T: Ord + Copy>(mut samples: Vec<T>) -> [T; 3] {
    samples.sort_unstable();
    [50, 95, 99].map(|p| samples[(p * samples.len()).div_ceil(100) - 1])
}

#[cfg(feature = "statement-metrics-tests")]
pub(super) fn check_peak_admission(metrics: &str) {
    for name in ["http_admission_active", "http_admission"] {
        let stage = Stage::read(metrics, name);
        let (_, within) = stage.buckets.iter().find(|(le, _)| *le == "0.25").unwrap();
        assert_budget(name, *within, stage.count);
    }
}

pub(super) fn check_admission_budget(within: usize, count: usize) {
    assert_budget("active admission", within, count);
}

fn assert_budget(stage: &str, within: usize, count: usize) {
    assert!(
        count > 0 && within >= (count * 95).div_ceil(100),
        "{stage} above 250 ms at P95: {within}/{count} within budget"
    );
}

const STAGES: [&str; 16] = [
    "http_admission",
    "http_admission_active",
    "feature_check",
    "reservation",
    "reservation_checkout",
    "queue",
    "dispatch",
    "quote",
    "quote_checkout",
    "quote_decode",
    "selection",
    "claim",
    "claim_checkout",
    "terminal_capture",
    "terminal_checkout",
    "terminal_reconcile",
];

// Only for an otherwise idle worker with one request between scrapes.
// A stage can be retried: measure the total per request, not per attempt.
#[derive(Default)]
pub(super) struct Sequential {
    previous: [(usize, f64); STAGES.len()],
    times: [Vec<i64>; STAGES.len()],
    streaming: Vec<bool>,
}

impl Sequential {
    pub(super) fn observe(&mut self, after: &str, warmup: Option<&str>, tools: bool, stream: bool) {
        if warmup.is_none() {
            self.streaming.push(stream);
        }
        for (i, stage) in STAGES.iter().enumerate() {
            let (n, seconds) = self.previous[i];
            let last = Stage::read(after, stage);
            let count = last.count - n;
            if *stage == "feature_check" {
                assert_eq!(count, usize::from(tools));
                if !tools {
                    continue;
                }
            }
            if stage.starts_with("http_admission")
                || stage.starts_with("terminal_")
                || matches!(*stage, "reservation" | "queue" | "dispatch")
            {
                assert_eq!(count, 1, "{stage}");
            }
            assert!(count > 0 && last.seconds >= seconds);
            self.previous[i] = (last.count, last.seconds);
            let us = ((last.seconds - seconds) * 1e6).round() as i64;
            if let Some(op) = warmup {
                eprintln!("{op} {stage} samples={count} total_us={us}");
            } else {
                self.times[i].push(us);
            }
        }
    }

    pub(super) fn report(self, expected: usize, tools: bool, streams: usize) -> usize {
        assert_eq!(self.streaming.len(), expected);
        assert_eq!(self.streaming.iter().filter(|&&s| s).count(), streams);
        let within_budget = self.report_slow_admissions();
        if expected > 0 {
            // Pair disjoint worker phases per request. Do not add the
            // checkout subphase twice, or subtract unrelated percentiles.
            let paired = self.admission_and_accounting();
            eprintln!(
                "admission_and_accounting p50_p95_p99_us={:?}",
                percentiles(paired)
            );
        }
        for (stage, samples) in STAGES.into_iter().zip(self.times) {
            if stage == "feature_check" && !tools {
                assert!(samples.is_empty());
                continue;
            }
            assert_eq!(samples.len(), expected);
            if streams > 0 && streams < expected {
                for (stream, label) in [(true, "sse"), (false, "json")] {
                    let group: Vec<_> = samples
                        .iter()
                        .zip(&self.streaming)
                        .filter_map(|(&us, &s)| (s == stream).then_some(us))
                        .collect();
                    eprintln!(
                        "{stage} {label} n={} p50_p95_p99_us={:?}",
                        group.len(),
                        percentiles(group)
                    );
                }
            }
            if expected > 0 {
                eprintln!("{stage} p50_p95_p99_us={:?}", percentiles(samples));
            }
        }
        within_budget
    }

    fn samples(&self, name: &str) -> &[i64] {
        &self.times[STAGES.iter().position(|&s| s == name).unwrap()]
    }

    fn admission_and_accounting(&self) -> Vec<i64> {
        let capture = self.samples("terminal_capture");
        let checkout = self.samples("terminal_checkout");
        let reconcile = self.samples("terminal_reconcile");
        self.samples("http_admission")
            .iter()
            .enumerate()
            .map(|(i, admission)| {
                assert!(checkout[i] <= capture[i]);
                admission + capture[i] + reconcile[i]
            })
            .collect()
    }

    // Compare phases from the same request. Independent stage percentiles
    // can come from different requests and some of the timings overlap.
    fn report_slow_admissions(&self) -> usize {
        let active = self.samples("http_admission_active");
        let mut slow: Vec<_> = (0..active.len()).filter(|&i| active[i] > 250_000).collect();
        slow.sort_by_key(|&i| std::cmp::Reverse(active[i]));
        eprintln!("admission_over_250ms={}/{}", slow.len(), active.len());
        let within_budget = active.len() - slow.len();
        for i in slow.into_iter().take(10) {
            let phases: Vec<_> = STAGES
                .iter()
                .zip(&self.times)
                .filter_map(|(name, values)| values.get(i).map(|us| format!("{name}={us}")))
                .collect();
            eprintln!("slow_sample={} us: {}", i + 1, phases.join(" "));
        }
        within_budget
    }
}

#[test]
fn accounting_is_paired_with_its_own_admission_without_counting_checkout_twice() {
    let mut series = Sequential::default();
    for (name, values) in [
        ("http_admission", [90, 5]),
        ("terminal_capture", [4, 95]),
        ("terminal_checkout", [3, 92]),
        ("terminal_reconcile", [7, 2]),
    ] {
        series.times[STAGES.iter().position(|&s| s == name).unwrap()] = values.to_vec();
    }
    assert_eq!(series.admission_and_accounting(), [101, 102]);
}

#[test]
fn uniform_budget_counts_the_boundary_and_excludes_warmup() {
    let mut series = Sequential::default();
    let mut micros = 0_u64;
    for n in 0..=100 {
        micros += if n <= 5 { 250_001 } else { 250_000 };
        let seconds = micros as f64 / 1e6;
        let count = n + 1;
        let scrape = STAGES
            .map(|stage| {
                format!(
                    "{METRIC}_count{{stage=\"{stage}\"}} {count}\n\
                     {METRIC}_sum{{stage=\"{stage}\"}} {seconds}\n\
                     {METRIC}_bucket{{stage=\"{stage}\",le=\"+Inf\"}} {count}\n"
                )
            })
            .concat();
        series.observe(&scrape, (n == 0).then_some("cold"), true, false);
    }
    let within = series.report(100, true, 0);
    assert_eq!(within, 95);
    check_admission_budget(within, 100);
}

#[test]
#[should_panic(expected = "94/100 within budget")]
fn six_slow_samples_fail_the_uniform_drill() {
    check_admission_budget(94, 100);
}

#[cfg(feature = "statement-metrics-tests")]
#[test]
#[should_panic(expected = "http_admission above 250 ms at P95: 94/100")]
fn fast_active_admission_does_not_hide_slow_queueing() {
    let metrics = [("http_admission_active", 100), ("http_admission", 94)]
        .map(|(stage, within)| {
            format!(
                "{METRIC}_count{{stage=\"{stage}\"}} 100\n\
                 {METRIC}_sum{{stage=\"{stage}\"}} 12\n\
                 {METRIC}_bucket{{stage=\"{stage}\",le=\"0.25\"}} {within}\n\
                 {METRIC}_bucket{{stage=\"{stage}\",le=\"+Inf\"}} 100\n"
            )
        })
        .concat();
    check_peak_admission(&metrics);
}

pub(super) fn check(workers: &[String], expected: usize) -> f64 {
    let measure = |stage: &str, per_request: bool| {
        let mut series = workers.iter().map(|text| Stage::read(text, stage));
        let mut total = series.next().unwrap();
        for part in series {
            total.merge(part);
        }
        let n = total.count;
        if per_request {
            assert_eq!(n, expected, "{stage}");
        } else {
            assert!(n >= expected, "{stage}: {n} < {expected}");
        }
        eprintln!(
            "{stage}: {n} observations, mean {:.3} ms, p50_p95_p99_upper_seconds={:?}",
            total.seconds * 1000.0 / n as f64,
            total.bounds()
        );
        total.seconds
    };
    let queue = measure("queue", true);
    measure("dispatch", true);
    let elapsed = measure("http_admission", true);
    let active = measure("http_admission_active", true);
    let capture = measure("terminal_capture", true);
    assert!(measure("terminal_checkout", true) <= capture);
    measure("terminal_reconcile", true);
    // Only sums are additive. Each observation is truncated to a microsecond.
    assert!(active > 0.0 && elapsed >= active);
    assert!((elapsed - active - queue).abs() <= (expected + 1) as f64 / 1e6);
    for stage in [
        "reservation",
        "reservation_checkout",
        "quote",
        "quote_checkout",
        "quote_decode",
        "selection",
        "selection_wait",
        "selection_locked",
        "claim",
        "claim_checkout",
    ] {
        measure(stage, false);
    }
    // These profiles finish every attempt before the scrape. Each attempt
    // checks out one connection; retries must appear in both series.
    for text in workers {
        for stage in ["reservation", "quote", "claim"] {
            let (attempts, total) = totals(text, stage).unwrap();
            let (checkouts, wait) = totals(text, &format!("{stage}_checkout")).unwrap();
            assert_eq!(attempts, checkouts, "{stage}");
            assert!(wait <= total, "{stage}: checkout {wait} > total {total}");
        }
    }
    queue
}

#[test]
fn a_quiet_worker_does_not_get_the_same_weight_as_a_busy_one() {
    let mut busy = Stage {
        buckets: vec![("0.1", 95), ("0.5", 97), ("+Inf", 98)],
        count: 98,
        seconds: 12.0,
    };
    busy.merge(Stage {
        buckets: vec![("0.1", 0), ("0.5", 1), ("+Inf", 2)],
        count: 2,
        seconds: 3.0,
    });
    assert_eq!(busy.bounds(), ["0.1", "0.1", "+Inf"]);
    assert_eq!((busy.count, busy.seconds), (100, 15.0));
}
