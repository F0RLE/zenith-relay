use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    Mixed,
    RelayOnlySince(u64),
}

/// A local preference keyed by the proven subscription workspace, not a login.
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

    pub(crate) fn set_mixed(&mut self, ledger: String, mixed: bool, now_ms: u64) -> bool {
        if mixed == self.relay_only_since(&ledger).is_none() {
            return false;
        }
        self.0.insert(
            ledger,
            if mixed {
                Coverage::Mixed
            } else {
                Coverage::RelayOnlySince(now_ms)
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::local_pool::models::GatewaySettings;

    #[test]
    fn weekly_capacity_preference_survives_settings_reload() {
        let mut settings = GatewaySettings::default();
        let missing = serde_json::to_value(&settings).unwrap();
        assert!(missing.get("weeklyCapacityCoverage").is_none());
        let coverage = &mut settings.weekly_capacity_coverage;
        assert_eq!(coverage.relay_only_since("a"), Some(0));
        assert!(coverage.set_mixed("a".into(), true, 10));
        let mut loaded: GatewaySettings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        let coverage = &mut loaded.weekly_capacity_coverage;
        assert_eq!(coverage.relay_only_since("a"), None);
        assert_eq!(coverage.relay_only_since("b"), Some(0));
        assert!(coverage.set_mixed("a".into(), false, 20));
        assert!(!coverage.set_mixed("a".into(), false, 30));
        let resumed: GatewaySettings =
            serde_json::from_value(serde_json::to_value(loaded).unwrap()).unwrap();
        assert_eq!(
            resumed.weekly_capacity_coverage.relay_only_since("a"),
            Some(20)
        );
    }
}
