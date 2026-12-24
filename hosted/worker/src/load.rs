use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use std::fs;
use std::time::Instant;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Load {
    pub cpu: u8,
    pub memory: u8,
    pub network_bps: u64,
    pub slots: u8,
    pub active: u8,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostStats {
    pub cores: u32,
    pub cpu: Option<u8>,
    pub memory: Option<u8>,
    pub ram_mib: Option<u64>,
    pub uptime_s: Option<u64>,
    pub rx_bps: Option<u64>,
    pub tx_bps: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadReport {
    pub version: String,
    pub host: HostStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<crate::Pressure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub https: Vec<std::net::Ipv4Addr>,
    pub slots: u8,
    pub active: u8,
}

impl LoadReport {
    pub fn load(&self) -> Load {
        Load {
            cpu: self.host.cpu.unwrap_or_default(),
            memory: self.host.memory.unwrap_or_default(),
            network_bps: self
                .host
                .rx_bps
                .unwrap_or_default()
                .saturating_add(self.host.tx_bps.unwrap_or_default()),
            slots: self.slots,
            active: self.active,
        }
    }
}

struct Counters {
    time: Instant,
    total: u64,
    idle: u64,
    traffic: Option<(u64, u64)>,
}

#[derive(Default)]
pub struct Sampler {
    previous: Option<Counters>,
    last: HostStats,
    pressure: crate::Pressure,
    #[cfg(windows)]
    system: Option<sysinfo::System>,
    #[cfg(windows)]
    networks: Option<sysinfo::Networks>,
}

impl Sampler {
    pub fn sample(&mut self) -> HostStats {
        if let Some(old) = &self.previous
            && old.time.elapsed().as_millis() < 1000
        {
            return self.last;
        }
        self.refresh();
        self.last
    }

    #[cfg(not(windows))]
    fn refresh(&mut self) {
        let cpu = fs::read_to_string("/proc/stat").unwrap_or_default();
        let memory = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let net = fs::read_to_string("/proc/net/dev").unwrap_or_default();
        let uptime = fs::read_to_string("/proc/uptime").unwrap_or_default();
        self.last = self.measure(&cpu, &memory, &net, &uptime, Instant::now());
        self.pressure = crate::Pressure::read(self.last, &net, &memory);
    }

    #[cfg(windows)]
    fn refresh(&mut self) {
        let mut host = HostStats {
            cores: std::thread::available_parallelism().map_or(0, |v| v.get() as u32),
            uptime_s: sysinfo::System::uptime().ok(),
            ..HostStats::default()
        };
        self.pressure = crate::Pressure::default();
        let warmed = self.system.is_some();
        if !warmed {
            self.system = sysinfo::System::new().ok();
        }
        if let Some(system) = &mut self.system {
            system.refresh_cpu_usage();
            system.refresh_memory();
            let cpu = system.global_cpu_usage();
            if warmed && !system.cpus().is_empty() && cpu.is_finite() {
                host.cpu = Some(cpu.round().clamp(0.0, 100.0) as u8);
            }
            let (total, free) = (system.total_memory(), system.available_memory());
            if total > 0 && free <= total {
                host.ram_mib = Some(total >> 20);
                host.memory = Some((u128::from(total - free) * 100 / u128::from(total)) as u8);
                self.pressure.available_mib = Some(free >> 20);
            }
        }
        if self.networks.is_none() {
            self.networks = sysinfo::Networks::new().ok();
        }
        // Do not infer link utilization from byte rates without a known speed.
        let traffic = self.networks.as_mut().and_then(|networks| {
            networks.refresh(true);
            networks
                .values()
                .filter(|i| i.ip_networks().iter().any(|ip| !ip.addr.is_loopback()))
                .map(|i| (i.total_received(), i.total_transmitted()))
                .reduce(|(rx, tx), (r, t)| (rx.saturating_add(r), tx.saturating_add(t)))
        });
        self.deltas(
            &mut host,
            Counters {
                time: Instant::now(),
                total: 0,
                idle: 0,
                traffic,
            },
        );
        self.last = host;
    }

    pub fn pressure(&self) -> crate::Pressure {
        self.pressure
    }

    #[cfg(any(not(windows), test))]
    fn measure(
        &mut self,
        cpu: &str,
        memory: &str,
        net: &str,
        uptime: &str,
        now: Instant,
    ) -> HostStats {
        let mut sample = HostStats {
            cores: std::thread::available_parallelism().map_or(0, |v| v.get() as u32),
            uptime_s: uptime.split('.').next().and_then(|s| s.parse().ok()),
            ..HostStats::default()
        };
        let ticks = cpu
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .skip(1)
            .take(8)
            .filter_map(|s| s.parse::<u64>().ok())
            .collect::<Vec<_>>();
        let total = ticks.iter().sum::<u64>();
        let idle =
            ticks.get(3).copied().unwrap_or_default() + ticks.get(4).copied().unwrap_or_default();
        let traffic = net
            .lines()
            .filter_map(|line| {
                let (name, counters) = line.split_once(':')?;
                if name.trim() == "lo" {
                    return None;
                }
                let mut fields = counters.split_whitespace();
                Some((
                    fields.next()?.parse::<u64>().ok()?,
                    fields.nth(7)?.parse::<u64>().ok()?,
                ))
            })
            .reduce(|(rx, tx), (r, t)| (rx.saturating_add(r), tx.saturating_add(t)));
        self.deltas(
            &mut sample,
            Counters {
                time: now,
                total,
                idle,
                traffic,
            },
        );
        let field = |key: &str| {
            memory.lines().find_map(|line| {
                line.strip_prefix(key)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        };
        if let (Some(total), Some(free)) = (field("MemTotal:"), field("MemAvailable:")) {
            sample.memory = Some((total.saturating_sub(free) * 100 / total.max(1)) as u8);
            sample.ram_mib = Some(total / 1024);
        }
        sample
    }

    fn deltas(&mut self, sample: &mut HostStats, reading: Counters) {
        let Some(old) = self.previous.replace(reading) else {
            return;
        };
        let new = self.previous.as_ref().unwrap();
        let elapsed = new.total.saturating_sub(old.total);
        if elapsed > 0 && old.total > 0 {
            sample.cpu = Some(
                (elapsed.saturating_sub(new.idle.saturating_sub(old.idle)) * 100 / elapsed) as u8,
            );
        }
        if let (Some((rx, tx)), Some((prev_rx, prev_tx))) = (new.traffic, old.traffic) {
            let seconds = new.time.duration_since(old.time).as_secs_f64().max(0.001);
            let rate = |bytes: u64| (bytes as f64 * 8.0 / seconds) as u64;
            sample.rx_bps = rx.checked_sub(prev_rx).map(rate);
            sample.tx_bps = tx.checked_sub(prev_tx).map(rate);
        }
    }
}

#[cfg(windows)]
#[test]
fn windows_samples_real_memory_and_waits_for_a_cpu_delta() {
    let mut sampler = Sampler::default();
    let initial = sampler.sample();
    assert!(initial.ram_mib > Some(0) && initial.memory.is_some());
    assert!(sampler.pressure().available_mib.is_some());
    assert_eq!(
        (initial.cpu, initial.rx_bps, initial.tx_bps),
        (None, None, None)
    );
    std::thread::sleep(std::time::Duration::from_millis(1050));
    assert!(matches!(sampler.sample().cpu, Some(0..=100)));
    assert_eq!(sampler.pressure().network_pct, None);
}

#[test]
fn linux_load_excludes_loopback_and_uses_available_memory_and_cpu_deltas() {
    let mut sampler = Sampler::default();
    let now = Instant::now();
    let mem = "MemTotal: 1024000 kB\nMemFree: 10 kB\nMemAvailable: 481280 kB";
    let net = "eth0: 100 0 0 0 0 0 0 0 50 0\nlo: 1000 0 0 0 0 0 0 0 500 0";
    let sample = sampler.measure("cpu  10 0 0 10 0", mem, net, "3720.25 10", now);
    assert_eq!(sample.memory, Some(53));
    assert_eq!(sample.ram_mib, Some(1000));
    assert_eq!(sample.uptime_s, Some(3720));
    assert_eq!(
        (sample.cpu, sample.rx_bps, sample.tx_bps),
        (None, None, None)
    );
    let sample = sampler.measure(
        "cpu  50 0 2 60 8 0 0 0 40 0",
        mem,
        "eth0: 300 0 0 0 0 0 0 0 100 0\nlo: 8000 0 0 0 0 0 0 0 2000 0",
        "3722.25 10",
        now + std::time::Duration::from_secs(2),
    );
    assert_eq!(sample.cpu, Some(42));
    assert_eq!(sample.rx_bps, Some(800));
    assert_eq!(sample.tx_bps, Some(200));
    let reset = sampler.measure(
        "",
        "",
        "eth0: 3 0 0 0 0 0 0 0 1",
        "",
        now + std::time::Duration::from_secs(4),
    );
    assert_eq!((reset.cpu, reset.rx_bps, reset.memory), (None, None, None));
}
