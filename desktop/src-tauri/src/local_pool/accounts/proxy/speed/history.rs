use super::ProxySpeedTestResult;
use crate::files::{atomic_write, read_optional_regular_file_bounded};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use std::{collections::HashSet, path::Path};

const FILE: &str = "proxy-speed-v1.json";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const TOTAL: usize = 256;
const PER_PROXY: usize = 6;

fn unavailable() -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Io, "proxy speed history unavailable")
}

// Only called under the setup guard. No endpoints, addresses or account data.
pub(crate) fn read(root: &Path, ids: &HashSet<&str>) -> Result<Vec<ProxySpeedTestResult>> {
    let Some(data) = read_optional_regular_file_bounded(&root.join(FILE), MAX_BYTES)
        .map_err(|_| unavailable())?
    else {
        return Ok(Vec::new());
    };
    let mut results: Vec<ProxySpeedTestResult> =
        serde_json::from_slice(&data).map_err(|_| unavailable())?;
    results.retain(|sample| {
        ids.contains(sample.proxy_id.as_str())
            && sample.error_code.is_none()
            && (1..=8_640_000_000_000_000).contains(&sample.measured_at_ms)
            && sample.download_mbps.is_some_and(|value| value > 0.0)
            && sample.rates.len() <= 32
            && sample.latencies.len() <= 17
            && sample.elapsed_ms <= super::END_MS
            && sample
                .rates
                .iter()
                .all(|&(time, value)| time <= sample.elapsed_ms && (0.0..=8_000.0).contains(&value))
            && sample
                .latencies
                .iter()
                .all(|&(time, _)| time <= super::END_MS)
    });
    results.truncate(TOTAL);
    Ok(results)
}

pub(crate) fn update(
    root: &Path,
    ids: &HashSet<&str>,
    sample: Option<&ProxySpeedTestResult>,
) -> Result<()> {
    let mut results = read(root, ids)?;
    if let Some(sample) = sample {
        let mut kept = 0;
        results.retain(|other| {
            if other.proxy_id != sample.proxy_id {
                return true;
            }
            kept += 1;
            kept < PER_PROXY
        });
        results.insert(0, sample.clone());
        results.truncate(TOTAL);
    } else if !root.join(FILE).exists() {
        return Ok(());
    }
    let json = serde_json::to_string(&results).map_err(|_| unavailable())?;
    if json.len() as u64 > MAX_BYTES {
        return Err(unavailable());
    }
    atomic_write(&root.join(FILE), &json).map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_is_bounded_newest_first_and_pruned_on_delete() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let ids = HashSet::from(["first", "second"]);
        for i in 1..10 {
            let sample = ProxySpeedTestResult {
                proxy_id: if i == 1 { "first" } else { "second" }.into(),
                measured_at_ms: i,
                download_mbps: Some(1.0),
                ..Default::default()
            };
            update(root, &ids, Some(&sample)).unwrap();
        }
        let results = read(root, &ids).unwrap();
        assert_eq!(results.len(), PER_PROXY + 1);
        assert_eq!(results[0].measured_at_ms, 9);
        update(root, &HashSet::from(["first"]), None).unwrap();
        assert_eq!(read(root, &ids).unwrap().len(), 1);
    }

    #[test]
    fn invalid_timestamps_and_graph_points_are_not_restored() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let ids = HashSet::from(["first"]);
        let mut sample = ProxySpeedTestResult {
            proxy_id: "first".into(),
            measured_at_ms: u64::MAX,
            download_mbps: Some(1.0),
            ..Default::default()
        };
        update(root, &ids, Some(&sample)).unwrap();
        assert!(read(root, &ids).unwrap().is_empty());
        sample.measured_at_ms = 1;
        sample.rates.push((10_000, 1.0));
        update(root, &ids, Some(&sample)).unwrap();
        assert!(read(root, &ids).unwrap().is_empty());
    }
}
