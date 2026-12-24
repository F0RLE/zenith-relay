use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    Mixed,
    RelayOnlySince(u64),
}

/// Legacy measurement cutoffs keyed by subscription workspace.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct WeeklyCapacityCoverage(BTreeMap<String, Coverage>);

impl WeeklyCapacityCoverage {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn relay_only_since(&self, ledger: &str) -> Option<u64> {
        match self.0.get(ledger) {
            None => Some(0),
            Some(Coverage::Mixed) => None,
            Some(Coverage::RelayOnlySince(since)) => Some(*since),
        }
    }

    pub(crate) fn resume_legacy_measurements(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        for coverage in self.0.values_mut() {
            if *coverage == Coverage::Mixed {
                // Never attribute a quota drop spanning the disabled period to Relay.
                *coverage = Coverage::RelayOnlySince(now_ms);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use crate::local_pool::models::GatewaySettings;

    #[test]
    fn weekly_capacity_resumes_legacy_measurements_only_once() {
        let mut saved = serde_json::to_value(GatewaySettings::default()).unwrap();
        assert!(saved.get("weeklyCapacityCoverage").is_none());
        saved["weeklyCapacityCoverage"] = serde_json::json!({
            "a": "mixed", "b": {"relay_only_since": 10}, "c": "mixed"
        });
        let mut loaded: GatewaySettings = serde_json::from_value(saved).unwrap();
        let coverage = &mut loaded.weekly_capacity_coverage;
        assert!(coverage.resume_legacy_measurements(20));
        let mut resumed: GatewaySettings =
            serde_json::from_value(serde_json::to_value(loaded).unwrap()).unwrap();
        let coverage = &mut resumed.weekly_capacity_coverage;
        assert!(!coverage.resume_legacy_measurements(30));
        assert_eq!(coverage.relay_only_since("a"), Some(20));
        assert_eq!(coverage.relay_only_since("b"), Some(10));
        assert_eq!(coverage.relay_only_since("c"), Some(20));
        assert_eq!(coverage.relay_only_since("other"), Some(0));
    }
}
