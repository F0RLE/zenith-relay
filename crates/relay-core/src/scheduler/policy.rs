use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod edits;
pub use edits::{PoolRoutingEdit, RotationPreset};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolRoutingMode {
    /// Compatibility-only value for reading a pre-1.1.3 policy. It is
    /// upgraded before a policy can reach the scheduler.
    Smart,
    #[default]
    Automatic,
    SubscriptionExpiry,
    #[serde(alias = "in_order")]
    RoundRobin,
    /// Opt into saved request shares without changing equal-cycling imports.
    WeightedRoundRobin,
    Failover,
}

impl PoolRoutingMode {
    /// Legacy policies must be upgraded before reaching either scheduler.
    pub fn runtime_mode(self) -> Option<super::rotation::RotationMode> {
        use super::rotation::RotationMode;
        Some(match self {
            Self::Automatic => RotationMode::Automatic,
            Self::SubscriptionExpiry => RotationMode::SubscriptionExpiry,
            Self::WeightedRoundRobin => RotationMode::WeightedRoundRobin,
            Self::Failover => RotationMode::Failover,
            Self::RoundRobin => RotationMode::RoundRobin,
            Self::Smart => return None,
        })
    }

    pub fn is_adaptive(self) -> bool {
        matches!(self, Self::Automatic | Self::SubscriptionExpiry)
    }
}

/// A supply boundary, not a ranking preference. The host decides whether
/// automatic mixed pools rotate both kinds or prefer configured accounts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolSupply {
    #[default]
    Mixed,
    AccountsOnly,
    ApiOnly,
    QuotaFallback,
}

impl PoolSupply {
    fn is_mixed(&self) -> bool {
        *self == Self::Mixed
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolMemberKind {
    Account,
    Source,
}

impl PoolMemberKind {
    fn key_prefix(self) -> &'static str {
        match self {
            Self::Account => "account:",
            Self::Source => "source:",
        }
    }

    pub(crate) fn member_key(self, id: &str) -> String {
        let prefix = self.key_prefix();
        let mut key = String::with_capacity(prefix.len() + id.len());
        key.push_str(prefix);
        key.push_str(id);
        key
    }

    pub(crate) fn member_id(self, key: &str) -> Option<&str> {
        key.strip_prefix(self.key_prefix())
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RotationMemberField {
    Weight,
    MaxConcurrency,
    RequestsPerMinute,
}

impl RotationMemberField {
    fn validate(self, value: u32) -> Result<(), &'static str> {
        let valid = match self {
            Self::Weight => (1..=100).contains(&value),
            Self::MaxConcurrency => value <= 1024,
            Self::RequestsPerMinute => value <= 1_000_000,
        };
        if valid {
            Ok(())
        } else {
            Err("pool member weight or limit is invalid")
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolRoutingMember {
    pub kind: PoolMemberKind,
    pub id: String,
    pub weight: u32,
    /// Zero leaves capacity unrestricted by this policy.
    pub max_concurrency: u32,
    /// A separate rolling limit on dispatches, not reservations or HTTP arrivals.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub requests_per_minute: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl PoolRoutingMember {
    pub fn validate_limits(concurrency: u32, rpm: u32) -> Result<(), &'static str> {
        RotationMemberField::MaxConcurrency.validate(concurrency)?;
        RotationMemberField::RequestsPerMinute.validate(rpm)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PoolRoutingPolicy {
    pub version: u8,
    pub mode: PoolRoutingMode,
    #[serde(default, skip_serializing_if = "PoolSupply::is_mixed")]
    pub supply: PoolSupply,
    /// Conservative admission: one request per account, capacity waits,
    /// an internal quota ceiling below provider limits, and no automatic
    /// reset-credit squeezing while ordinary capacity is exhausted.
    #[serde(default, skip_serializing_if = "is_false")]
    pub conservative: bool,
    pub members: Vec<PoolRoutingMember>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for PoolRoutingPolicy {
    fn default() -> Self {
        Self {
            version: 3,
            mode: PoolRoutingMode::Automatic,
            supply: PoolSupply::Mixed,
            conservative: false,
            members: Vec::new(),
        }
    }
}

impl PoolRoutingPolicy {
    pub fn is_current_rotation(&self) -> bool {
        self.version == 3 && self.mode != PoolRoutingMode::Smart
    }

    pub fn is_conservative(&self) -> bool {
        self.conservative
    }

    pub fn validate_activation(&self) -> Result<(), &'static str> {
        self.validate()?;
        if !self.is_current_rotation() {
            return Err("unsupported runtime rotation policy version");
        }
        Ok(())
    }

    pub fn remap_member_ids(
        &mut self,
        ids: &BTreeMap<(PoolMemberKind, String), String>,
    ) -> Result<(), &'static str> {
        let mut remapped = self.clone();
        for member in &mut remapped.members {
            member.id = ids
                .get(&(member.kind, member.id.clone()))
                .ok_or("pool routing references a member missing from the preset")?
                .clone();
        }
        remapped.validate()?;
        *self = remapped;
        Ok(())
    }

    pub fn validate_update(
        &self,
        existing_policy: &Self,
        expected: Option<&Self>,
    ) -> Result<(), &'static str> {
        self.validate()?;
        if self.version != existing_policy.version {
            return Err("unsupported pool routing policy version for this runtime");
        }
        if expected != Some(existing_policy) {
            return Err("pool routing changed; reload the current policy before saving");
        }
        let identities = |policy: &Self| {
            policy
                .members
                .iter()
                .map(|m| (m.kind, m.id.clone()))
                .collect::<BTreeSet<_>>()
        };
        if identities(self) != identities(existing_policy) {
            return Err("pool membership changed; reload the current policy before saving");
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), &'static str> {
        if !matches!(self.version, 1..=3)
            || (self.version < 3 && !self.supply.is_mixed())
            || (self.version == 1 && self.mode == PoolRoutingMode::Automatic)
            || (self.version >= 2 && self.mode == PoolRoutingMode::Smart)
            || (self.version < 3
                && matches!(
                    self.mode,
                    PoolRoutingMode::WeightedRoundRobin
                        | PoolRoutingMode::Failover
                        | PoolRoutingMode::SubscriptionExpiry
                ))
        {
            return Err("unsupported pool routing policy version");
        }
        if self.members.len() > 4096 {
            return Err("pool routing policy has too many members");
        }
        let mut seen = BTreeSet::new();
        for member in &self.members {
            if member.id.trim().is_empty()
                || member.id.trim() != member.id
                || member.id.len() > 256
                || member.id.chars().any(char::is_control)
            {
                return Err("pool routing member id is invalid");
            }
            if !seen.insert((member.kind, &member.id)) {
                return Err("pool routing members must be unique");
            }
            RotationMemberField::Weight.validate(member.weight)?;
            PoolRoutingMember::validate_limits(member.max_concurrency, member.requests_per_minute)?;
        }
        Ok(())
    }

    /// Reconcile inventory, never transient health: disabled and exhausted
    /// members keep their position, while new members append exactly once.
    pub fn reconcile(&self, members: Vec<PoolRoutingMember>) -> Self {
        let mut reconciled_policy = self.clone();
        reconciled_policy.reconcile_inventory(members);
        reconciled_policy
    }

    fn reconcile_inventory(&mut self, mut inventory: Vec<PoolRoutingMember>) {
        let known: BTreeSet<_> = inventory.iter().map(|m| (m.kind, m.id.as_str())).collect();
        self.members
            .retain(|m| known.contains(&(m.kind, m.id.as_str())));
        let existing: BTreeSet<_> = self
            .members
            .iter()
            .map(|m| (m.kind, m.id.as_str()))
            .collect();
        inventory.retain(|m| !existing.contains(&(m.kind, m.id.as_str())));
        self.members.append(&mut inventory);
    }
}

pub fn resolve_pool_routing(
    saved: Option<&PoolRoutingPolicy>,
    mut inventory: Vec<(PoolMemberKind, String, i32, u32)>,
) -> PoolRoutingPolicy {
    // Legacy roles become an initial visible order, never runtime type gates.
    let tier = |kind: PoolMemberKind, priority: i32| match kind {
        PoolMemberKind::Account => 1,
        PoolMemberKind::Source if priority >= 1_000_000 => 2,
        PoolMemberKind::Source if priority <= -1_000_000 => -1,
        PoolMemberKind::Source => 0,
    };
    inventory.sort_by(|a, b| {
        tier(b.0, b.2)
            .cmp(&tier(a.0, a.2))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    let members = inventory
        .into_iter()
        .map(|(kind, id, _, weight)| PoolRoutingMember {
            kind,
            id,
            weight,
            max_concurrency: 0,
            requests_per_minute: 0,
        })
        .collect();
    let mut policy = saved.cloned().unwrap_or_default();
    policy.upgrade_legacy_format();
    policy.reconcile_inventory(members);
    policy
}

impl PoolRoutingPolicy {
    /// Only known legacy mode/version pairs change. Inventory order,
    /// weights, concurrency and all unrelated settings remain untouched.
    /// Validation remains mandatory: unknown versions and corrupt values are
    /// never silently clamped or treated as a supported legacy policy.
    pub(crate) fn upgrade_legacy_format(&mut self) {
        let supported = matches!(
            (self.version, self.mode),
            (1, PoolRoutingMode::Smart | PoolRoutingMode::RoundRobin)
                | (2, PoolRoutingMode::Automatic | PoolRoutingMode::RoundRobin)
        );
        if supported && self.supply.is_mixed() {
            self.version = 3;
            if self.mode == PoolRoutingMode::Smart {
                self.mode = PoolRoutingMode::Automatic;
            }
        }
    }
}
#[cfg(test)]
mod tests;
