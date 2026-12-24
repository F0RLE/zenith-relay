//! Time spent on the worker link only. No time waiting for the client to
//! upload, for supplier TLS, or for the provider to generate output.
use super::{Duration, Instant};
use std::{collections::BTreeMap, net::Ipv4Addr};
use zenith_relay_worker::{BLOCK, BODY_LIMIT};

#[derive(Clone, Copy)]
pub(super) enum Job {
    Buffer(usize),
    Encode(usize),
    Decode(usize),
    Connect(Ipv4Addr),
}

impl Job {
    fn blocks(self) -> u64 {
        match self {
            Self::Encode(n) => n.div_ceil(BLOCK).max(1) as u64,
            _ => 1,
        }
    }

    // Budget the worst-case allocation independently of the size we time.
    pub fn reserved(self) -> usize {
        match self {
            Self::Buffer(n) => n,
            Self::Encode(n) => n.max(BLOCK),
            Self::Decode(_) => BODY_LIMIT,
            Self::Connect(_) => BLOCK,
        }
    }
}

#[derive(Default)]
struct Sample {
    last: Option<Instant>,
    count: u8,
    micros: u64,
    failed: Option<Instant>,
}

impl Sample {
    fn fresh(&self) -> bool {
        self.last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
    }

    fn observe(&mut self, elapsed: Duration) {
        let us = elapsed.as_micros().min(5_000_000) as u64;
        if self.fresh() {
            self.micros = (self.micros * 3 + us) / 4;
            self.count = self.count.saturating_add(1);
        } else {
            self.micros = us;
            self.count = 1;
        }
        self.last = Some(Instant::now());
    }

    fn estimate(&self, link_ms: u64) -> Option<u64> {
        if self
            .failed
            .is_some_and(|at| at.elapsed() < Duration::from_secs(6))
        {
            return None;
        }
        Some(if self.count >= 4 && self.fresh() {
            self.micros.div_ceil(1_000).max(1)
        } else {
            // A cold job still needs at least one exchange over this link.
            link_ms.max(1)
        })
    }
}

// Fixed size bands avoid extrapolating a tiny frame's RTT to an entire upload.
#[derive(Default)]
pub(super) struct Costs {
    pub link_ms: u64,
    encode: [Sample; 3],
    decode: [Sample; 3],
    buffer: [Sample; 3],
    connect: BTreeMap<Ipv4Addr, Sample>,
}

impl Costs {
    // The map is bounded by the currently approved targets of this one link.
    pub fn targets(&mut self, targets: &[Ipv4Addr]) {
        self.connect.retain(|ip, _| targets.contains(ip));
        for &ip in targets {
            self.connect.entry(ip).or_default();
        }
    }

    fn sample_mut(&mut self, job: Job) -> Option<&mut Sample> {
        Some(match job {
            Job::Encode(n) => &mut self.encode[encode_band(n)],
            Job::Decode(n) => &mut self.decode[decode_band(n)],
            Job::Buffer(n) => &mut self.buffer[buffer_band(n)],
            Job::Connect(ip) => self.connect.get_mut(&ip)?,
        })
    }

    pub fn observe(&mut self, job: Job, elapsed: Duration) {
        if let Some(sample) = self.sample_mut(job) {
            sample.observe(elapsed);
        }
    }

    pub fn failed(&mut self, job: Job) {
        if let Some(sample) = self.sample_mut(job) {
            sample.failed = Some(Instant::now());
        }
    }

    pub fn estimate(&self, job: Job) -> Option<u64> {
        let sample = match job {
            Job::Encode(n) => &self.encode[encode_band(n)],
            Job::Decode(n) => &self.decode[decode_band(n)],
            Job::Buffer(n) => &self.buffer[buffer_band(n)],
            Job::Connect(ip) => self.connect.get(&ip)?,
        };
        let ms = sample.estimate(self.link_ms)?;
        Some(ms.saturating_mul(job.blocks()).min(2_000))
    }
}

fn encode_band(n: usize) -> usize {
    usize::from(n > 16 * 1024) + usize::from(n > 64 * 1024)
}

fn decode_band(n: usize) -> usize {
    usize::from(n > 64 * 1024) + usize::from(n > 512 * 1024)
}

fn buffer_band(n: usize) -> usize {
    usize::from(n > 1024 * 1024) + usize::from(n > 2 * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn connect_backoff_is_per_approved_destination_and_expires() {
        let mut costs = Costs::default();
        let a = Ipv4Addr::new(192, 0, 2, 1);
        let b = Ipv4Addr::new(192, 0, 2, 2);
        costs.targets(&[a, b]);
        for _ in 0..4 {
            costs.observe(Job::Connect(a), Duration::from_millis(35));
        }
        assert_eq!(costs.estimate(Job::Connect(a)), Some(35));
        costs.failed(Job::Connect(a));
        assert_eq!(costs.estimate(Job::Connect(a)), None);
        assert_eq!(costs.estimate(Job::Connect(b)), Some(1));
        assert_eq!(costs.estimate(Job::Encode(BLOCK)), Some(1));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(costs.estimate(Job::Connect(a)), Some(35));
        costs.targets(&[b]);
        costs.observe(Job::Connect(a), Duration::from_millis(5));
        costs.failed(Job::Connect(a));
        assert_eq!(costs.estimate(Job::Connect(a)), None);
    }

    #[tokio::test(start_paused = true)]
    async fn cold_jobs_pay_link_time_and_faults_only_hold_the_affected_size_band() {
        let mut costs = Costs {
            link_ms: 23,
            ..Default::default()
        };
        assert_eq!(costs.estimate(Job::Encode(2 * BLOCK)), Some(46));
        costs.failed(Job::Encode(4096));
        assert_eq!(costs.estimate(Job::Encode(8192)), None);
        assert_eq!(costs.estimate(Job::Decode(4096)), Some(23));
        assert_eq!(costs.estimate(Job::Encode(BLOCK)), Some(23));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(costs.estimate(Job::Encode(8192)), Some(23));
    }

    #[test]
    fn size_bands_never_reduce_a_reservation_or_mix_distinct_operations() {
        let mut costs = Costs::default();
        for _ in 0..4 {
            costs.observe(Job::Buffer(BODY_LIMIT), Duration::from_millis(80));
            costs.observe(Job::Decode(32_768), Duration::from_millis(25));
            costs.observe(Job::Encode(BLOCK), Duration::from_millis(7));
        }
        assert_eq!(costs.estimate(Job::Buffer(BODY_LIMIT)), Some(80));
        assert_eq!(costs.estimate(Job::Buffer(524_288)), Some(1));
        assert_eq!(costs.estimate(Job::Decode(32_768)), Some(25));
        assert_eq!(costs.estimate(Job::Decode(BODY_LIMIT)), Some(1));
        assert_eq!(costs.estimate(Job::Encode(2 * BLOCK)), Some(14));
        assert_eq!(Job::Decode(1).reserved(), BODY_LIMIT);
        assert_eq!(Job::Encode(4096).reserved(), BLOCK);
    }
}
