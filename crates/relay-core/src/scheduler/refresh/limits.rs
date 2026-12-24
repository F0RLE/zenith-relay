use super::{RefreshCoordinator, RefreshEntry, RefreshKind};

/// Management traffic is separate from inference leases. These are runtime
/// bounds, not a provider promise; adapters can impose a longer Retry-After.
#[derive(Clone, Copy, Debug)]
pub struct RefreshLimits {
    pub max_entries: usize,
    pub concurrent: usize,
    pub per_origin: usize,
    pub reserved_auth: usize,
    pub start_spacing_ms: u64,
    pub origin_spacing_ms: u64,
    pub minimum_interval_ms: u64,
}

impl Default for RefreshLimits {
    fn default() -> Self {
        Self {
            // Entries count work classes, not connections. Allow all six
            // classes for 10k members without preallocating the map.
            max_entries: 65_536,
            concurrent: 8,
            per_origin: 3,
            reserved_auth: 1,
            start_spacing_ms: 50,
            origin_spacing_ms: 250,
            minimum_interval_ms: 1_000,
        }
    }
}

// Weighted class round-robin. Auth has reserved capacity AND a larger share,
// but continuously due auth/quota cannot starve models or balance forever.
const CLASS_ORDER: [RefreshKind; 8] = [
    RefreshKind::Auth,
    RefreshKind::Quota,
    RefreshKind::Auth,
    RefreshKind::Models,
    RefreshKind::Quota,
    RefreshKind::Balance,
    RefreshKind::Metadata,
    RefreshKind::Prices,
];

impl RefreshCoordinator {
    pub(super) fn class_distance(&self, kind: RefreshKind) -> usize {
        (0..CLASS_ORDER.len())
            .find(|offset| CLASS_ORDER[(self.class_cursor + offset) % CLASS_ORDER.len()] == kind)
            .unwrap_or(CLASS_ORDER.len())
    }

    pub(super) fn advance_class(&mut self, kind: RefreshKind) {
        self.class_cursor = (self.class_cursor + self.class_distance(kind) + 1) % CLASS_ORDER.len();
    }

    pub(super) fn eligible_at(&self, kind: RefreshKind, entry: &RefreshEntry) -> Option<u64> {
        let due = entry.due_ms()?;
        if entry.in_flight.is_some()
            || entry.unsupported
            || !self.capacity.allows(&entry.origin, kind.management_class())
        {
            return None;
        }
        Some(
            due.max(self.next_start_ms).max(
                self.origin_next_start
                    .get(&entry.origin)
                    .copied()
                    .unwrap_or_default(),
            ),
        )
    }
}
