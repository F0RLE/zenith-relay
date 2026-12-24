//! Local measurements only. Missing counters are not a zero-utilization sample.
use super::HostStats;
use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use std::fs;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    #[default]
    Normal,
    Busy,
    Critical,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pressure {
    pub available_mib: Option<u64>,
    pub memory_pct: Option<u8>,
    pub io_stall_pct: Option<u8>,
    pub cpu_stall_pct: Option<u8>,
    pub network_pct: Option<u8>,
}

impl Pressure {
    pub fn valid(&self) -> bool {
        [
            self.memory_pct,
            self.io_stall_pct,
            self.cpu_stall_pct,
            self.network_pct,
        ]
        .into_iter()
        .flatten()
        .all(|n| n <= 100)
    }

    pub fn severity(self, host: &HostStats) -> Severity {
        use Severity::*;
        let memory = self.memory_pct.max(host.memory);
        if host.cpu >= Some(98)
            || memory >= Some(95)
            || self.io_stall_pct >= Some(40)
            || self.cpu_stall_pct >= Some(75)
        {
            Critical
        } else if host.cpu >= Some(85)
            || memory >= Some(90)
            || self.io_stall_pct >= Some(10)
            || self.cpu_stall_pct >= Some(25)
            || self.network_pct >= Some(85)
        {
            Busy
        } else {
            Normal
        }
    }

    #[cfg(not(windows))]
    pub(super) fn read(host: HostStats, net: &str, memory: &str) -> Self {
        let counter = |name| fs::read_to_string(name).ok()?.trim().parse::<u64>().ok();
        let mut pressure = Self {
            available_mib: field(memory, "MemAvailable:").map(|kb| kb / 1024),
            io_stall_pct: stall("/proc/pressure/io", "full"),
            cpu_stall_pct: stall("/proc/pressure/cpu", "some"),
            network_pct: utilization(net, host, |name| {
                counter(format!("/sys/class/net/{name}/speed"))
            }),
            ..Self::default()
        };
        // In a cgroup namespace /proc/meminfo can describe the entire host.
        if let (Some(limit), Some(used)) = (
            counter("/sys/fs/cgroup/memory.max".into()),
            counter("/sys/fs/cgroup/memory.current".into()),
        ) {
            let stats = fs::read_to_string("/sys/fs/cgroup/memory.stat").unwrap_or_default();
            let reclaimable = field(&stats, "inactive_file").filter(|n| *n <= used);
            pressure.constrain_memory(limit, used - reclaimable.unwrap_or_default());
        }
        pressure.cpu_stall_pct = pressure
            .cpu_stall_pct
            .max(stall("/sys/fs/cgroup/cpu.pressure", "some"));
        pressure.io_stall_pct = pressure
            .io_stall_pct
            .max(stall("/sys/fs/cgroup/io.pressure", "full"));
        pressure
    }

    #[cfg(any(not(windows), test))]
    fn constrain_memory(&mut self, limit: u64, used: u64) {
        if limit == 0 {
            return;
        }
        let remaining = limit.saturating_sub(used) / (1024 * 1024);
        self.available_mib = Some(self.available_mib.map_or(remaining, |v| v.min(remaining)));
        self.memory_pct = Some((u128::from(used.min(limit)) * 100 / u128::from(limit)) as u8);
    }
}

#[cfg(any(not(windows), test))]
fn field(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next()? == name).then_some(())?;
        fields.next()?.parse().ok()
    })
}

#[cfg(not(windows))]
fn stall(path: &str, class: &str) -> Option<u8> {
    parse_stall(&fs::read_to_string(path).ok()?, class)
}

#[cfg(any(not(windows), test))]
fn parse_stall(text: &str, class: &str) -> Option<u8> {
    let line = text
        .lines()
        .find(|line| line.split_whitespace().next() == Some(class))?;
    let value = line
        .split_whitespace()
        .find_map(|s| s.strip_prefix("avg10="))?;
    let pct: f64 = value.parse().ok()?;
    (0.0..=100.0).contains(&pct).then_some(pct as u8)
}

// Never divide aggregate traffic by a single interface's rate on a multihomed host.
#[cfg(any(not(windows), test))]
fn utilization(net: &str, host: HostStats, speed: impl FnOnce(&str) -> Option<u64>) -> Option<u8> {
    let mut interfaces = net.lines().filter_map(|line| {
        let name = line.split_once(':')?.0.trim();
        (name != "lo" && !name.is_empty() && !name.contains('/')).then_some(name)
    });
    let name = interfaces.next()?;
    if interfaces.next().is_some() {
        return None;
    }
    let bps = speed(name)?.checked_mul(1_000_000)?;
    let peak = host.tx_bps?.max(host.rx_bps?);
    Some((peak.saturating_mul(100).checked_div(bps)?).min(100) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_pressure_is_not_cpu_and_unknown_is_not_idle() {
        let data = "some avg10=76.77 avg60=80\nfull avg10=10.53 avg60=5";
        assert_eq!(parse_stall(data, "full"), Some(10));
        assert_eq!(parse_stall("full avg10=NaN", "full"), None);
        let mut p = Pressure::default();
        let host = HostStats::default();
        assert_eq!(p.available_mib, None);
        p.io_stall_pct = parse_stall(data, "full");
        assert_eq!(p.severity(&host), Severity::Busy);
        p.io_stall_pct = Some(50);
        assert_eq!(p.severity(&host), Severity::Critical);
    }

    #[test]
    fn respect_container_memory_and_only_known_full_duplex_rates() {
        assert_eq!(field("MemAvailable: 1234 kB", "MemAvailable:"), Some(1234));
        assert_eq!(field("inactive_file 98", "inactive_file"), Some(98));
        assert_eq!(field("inactive_file_other 99", "inactive_file"), None);
        let mut p = Pressure {
            available_mib: Some(8000),
            ..Pressure::default()
        };
        p.constrain_memory(1024 << 20, 980 << 20);
        assert_eq!(p.available_mib, Some(44));
        assert_eq!(p.severity(&HostStats::default()), Severity::Critical);
        let host = HostStats {
            rx_bps: Some(880_000_000),
            tx_bps: Some(750_000_000),
            ..HostStats::default()
        };
        assert_eq!(
            utilization("lo: 0\neth0: 0", host, |_| Some(1000)),
            Some(88)
        );
        assert_eq!(utilization("eth0: 0\neth1: 0", host, |_| Some(1000)), None);
        assert_eq!(utilization("eth0: 0", host, |_| Some(0)), None);
    }
}
