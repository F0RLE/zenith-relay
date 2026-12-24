use super::*;
use std::collections::btree_map::Entry;

impl RefreshCoordinator {
    pub fn new(limits: RefreshLimits) -> Result<Self, &'static str> {
        let invalid = "refresh limits must leave capacity for ordinary work";
        if limits.max_entries == 0 {
            return Err(invalid);
        }
        let capacity =
            OriginCapacity::new(limits.concurrent, limits.per_origin, limits.reserved_auth)
                .ok_or(invalid)?;
        Ok(Self {
            entries: BTreeMap::new(),
            jobs: BTreeMap::new(),
            capacity,
            next_job_id: 0,
            limits,
            next_start_ms: 0,
            origin_next_start: BTreeMap::new(),
            class_cursor: 0,
        })
    }

    pub fn register(
        &mut self,
        identity: RefreshIdentity,
        kind: RefreshKind,
        now_ms: u64,
        active: bool,
        due_now: bool,
    ) -> bool {
        let origin = identity.member_id.clone();
        self.register_origin(identity, kind, origin, now_ms, active, due_now)
    }

    pub fn register_origin(
        &mut self,
        identity: RefreshIdentity,
        kind: RefreshKind,
        origin: String,
        now_ms: u64,
        active: bool,
        due_now: bool,
    ) -> bool {
        let identity_for_spread = identity.clone();
        let Some(entry) = self.register_entry(RefreshKey { identity, kind }, Some(origin), active)
        else {
            return false;
        };
        let due = if due_now {
            Some(staggered_due(&identity_for_spread, kind, now_ms, true))
        } else {
            entry.interval_ms(kind, active).map(|interval| {
                staggered_due(
                    &identity_for_spread,
                    kind,
                    now_ms.saturating_add(interval),
                    false,
                )
            })
        };
        // Registration is reconciliation, not an observation dirty event.
        // Repeated startup/manual registrations join existing work.
        if entry.in_flight.is_none() {
            entry.schedule(due);
        }
        true
    }

    pub fn schedule_at(
        &mut self,
        identity: RefreshIdentity,
        kind: RefreshKind,
        due_at_ms: u64,
        active: bool,
    ) -> bool {
        let Some(entry) = self.register_entry(RefreshKey { identity, kind }, None, active) else {
            return false;
        };
        entry.schedule(Some(due_at_ms));
        true
    }

    fn register_entry(
        &mut self,
        key: RefreshKey,
        origin: Option<String>,
        active: bool,
    ) -> Option<&mut RefreshEntry> {
        let has_capacity = self.entries.len() < self.limits.max_entries;
        match self.entries.entry(key) {
            Entry::Occupied(entry) => {
                let entry = entry.into_mut();
                entry.active = active;
                Some(entry)
            }
            Entry::Vacant(entry) if has_capacity => {
                let origin = origin.unwrap_or_else(|| entry.key().identity.member_id.clone());
                Some(entry.insert(RefreshEntry::new(origin, active)))
            }
            Entry::Vacant(_) => None,
        }
    }

    pub fn set_active(&mut self, identity: &RefreshIdentity, active: bool, now_ms: u64) -> bool {
        let mut changed = false;
        for (key, refresh_entry) in self
            .entries
            .range_mut(RefreshKey::member_range(&identity.member_id))
        {
            if &key.identity != identity || refresh_entry.active == active {
                continue;
            }
            if refresh_entry.reader.is_some() && refresh_entry.in_flight.is_some() {
                // Completion uses the new cadence. Do not queue an extra read
                // or misclassify a saved startup schedule as an incoming header.
                refresh_entry.active = active;
                changed = true;
                continue;
            }
            if key.kind == RefreshKind::Quota
                && refresh_entry.automatic
                && !refresh_entry.unsupported
                && let Some(schedule) = refresh_entry.passive_quota_schedule
            {
                let interval = refresh_entry
                    .interval_ms(RefreshKind::Quota, active)
                    .expect("quota has a cadence");
                refresh_entry.set_passive_quota_schedule(schedule.with_interval(now_ms, interval));
            } else if active && refresh_entry.automatic {
                // Only the idle -> active transition can accelerate a periodic job.
                refresh_entry.schedule(refresh_entry.interval_ms(key.kind, true).map(|i| {
                    staggered_due(
                        &key.identity,
                        key.kind,
                        refresh_entry
                            .last_success_ms
                            .unwrap_or(now_ms)
                            .saturating_add(i),
                        false,
                    )
                    .max(now_ms)
                }));
            }
            refresh_entry.active = active;
            changed = true;
        }
        changed
    }

    /// Observation changes during a send coalesce into one follow-up. Unlike
    /// dirty events, repeated callers use request_now and only join that send.
    pub fn mark_dirty(
        &mut self,
        identity: &RefreshIdentity,
        kind: RefreshKind,
        now_ms: u64,
    ) -> bool {
        let key = RefreshKey {
            identity: identity.clone(),
            kind,
        };
        let Some(refresh_entry) = self.entries.get_mut(&key) else {
            return false;
        };
        if refresh_entry.unsupported || !refresh_entry.automatic {
            return false;
        }
        if refresh_entry.in_flight.is_some() {
            refresh_entry.dirty = true;
        } else {
            refresh_entry.schedule_event(now_ms);
        }
        true
    }

    /// A persisted, fresh inference header can replace the next automatic
    /// quota poll for the same account scope. Manual requests, dirty events and
    /// provider-reported reset checks remain explicit work and are not delayed.
    pub fn observe_passive_quota(
        &mut self,
        identity: &RefreshIdentity,
        now_ms: u64,
        age_ms: u64,
        observed_at_wall_ms: u64,
    ) -> bool {
        self.observe_passive_remaining(identity, now_ms, age_ms, observed_at_wall_ms, None)
    }

    pub(super) fn observe_passive_remaining(
        &mut self,
        identity: &RefreshIdentity,
        now_ms: u64,
        age_ms: u64,
        observed_at_wall_ms: u64,
        remaining: Option<u16>,
    ) -> bool {
        let Some(refresh_entry) = self.entries.get_mut(&RefreshKey {
            identity: identity.clone(),
            kind: RefreshKind::Quota,
        }) else {
            return false;
        };
        if !refresh_entry.automatic || refresh_entry.unsupported {
            return false;
        }
        if refresh_entry
            .passive_observation_wall_ms
            .is_some_and(|previous_observation_ms| previous_observation_ms >= observed_at_wall_ms)
        {
            return false;
        }
        let previous_low = refresh_entry.low_quota;
        refresh_entry.low_quota = reader::low_quota(remaining);
        let interval = refresh_entry
            .interval_ms(RefreshKind::Quota, refresh_entry.active)
            .expect("quota has a cadence");
        if age_ms >= interval {
            refresh_entry.low_quota = previous_low;
            return false;
        }
        refresh_entry.passive_observation_wall_ms = Some(observed_at_wall_ms);
        refresh_entry.last_success_ms = Some(now_ms.saturating_sub(age_ms));
        refresh_entry.failed = false;
        if let Some(reader) = &mut refresh_entry.reader {
            reader.succeeded();
        }
        refresh_entry
            .set_passive_quota_schedule(PassiveQuotaSchedule::new(now_ms, age_ms, interval));
        true
    }

    pub fn request_now(
        &mut self,
        identity: &RefreshIdentity,
        kind: RefreshKind,
        now_ms: u64,
    ) -> bool {
        let key = RefreshKey {
            identity: identity.clone(),
            kind,
        };
        let Some(refresh_entry) = self.entries.get_mut(&key) else {
            return false;
        };
        // Explicit manual recheck may retry an unsupported kind, never bypass a hint.
        refresh_entry.unsupported = false;
        if refresh_entry.in_flight.is_none() {
            refresh_entry.manual = true;
            refresh_entry.schedule(Some(now_ms));
        }
        true
    }

    /// Record the provider floor before host persistence/finalization, which
    /// can itself fail or be superseded by a newer passive observation.
    pub fn defer_until(&mut self, identity: &RefreshIdentity, kind: RefreshKind, until_ms: u64) {
        if let Some(refresh_entry) = self.entries.get_mut(&RefreshKey {
            identity: identity.clone(),
            kind,
        }) {
            refresh_entry.not_before_ms = refresh_entry.not_before_ms.max(until_ms);
        }
    }
}

mod run;
