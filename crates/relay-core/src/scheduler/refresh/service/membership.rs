use super::*;

impl<T: Send + Sync + 'static> RefreshService<T> {
    pub fn mark_dirty(&self, identity: &RefreshIdentity, kind: RefreshKind) -> bool {
        let changed = self
            .state
            .lock()
            .expect("refresh state poisoned")
            .coordinator
            .mark_dirty(identity, kind, self.now_ms());
        if changed {
            self.signal();
        }
        changed
    }

    /// Host calls this only after a validated passive quota snapshot was
    /// persisted. The age is measured from the oldest supplied quota window.
    pub fn observe_passive_quota(
        &self,
        identity: &RefreshIdentity,
        age_ms: u64,
        observed_at_wall_ms: u64,
    ) -> bool {
        self.observe_passive_remaining(identity, age_ms, observed_at_wall_ms, None)
    }

    pub(crate) fn observe_passive_remaining(
        &self,
        identity: &RefreshIdentity,
        age_ms: u64,
        observed_at_wall_ms: u64,
        remaining: Option<u16>,
    ) -> bool {
        let observed = self
            .state
            .lock()
            .expect("refresh state poisoned")
            .coordinator
            .observe_passive_remaining(
                identity,
                self.now_ms(),
                age_ms,
                observed_at_wall_ms,
                remaining,
            );
        if observed {
            self.signal();
        }
        observed
    }

    pub fn set_active(&self, identity: &RefreshIdentity, active: bool) {
        let changed = self
            .state
            .lock()
            .expect("refresh state poisoned")
            .coordinator
            .set_active(identity, active, self.now_ms());
        if changed {
            self.signal();
        }
    }

    /// A host event may accelerate a registered automatic job, never bypass a
    /// provider floor or revive an unsupported/disabled resource kind.
    pub fn schedule_after(
        &self,
        identity: &RefreshIdentity,
        kind: RefreshKind,
        delay_ms: u64,
    ) -> bool {
        let mut service_state = self.state.lock().expect("refresh state poisoned");
        let scheduled = service_state.coordinator.schedule_event(
            identity,
            kind,
            self.now_ms().saturating_add(delay_ms),
        );
        drop(service_state);
        self.signal();
        scheduled
    }

    pub fn in_flight(&self, identity: &RefreshIdentity, kind: RefreshKind) -> bool {
        self.state
            .lock()
            .expect("refresh state poisoned")
            .coordinator
            .in_flight(identity, kind)
    }

    pub fn remove_member(&self, member_id: &str) -> bool {
        let mut service_state = self.state.lock().expect("refresh state poisoned");
        let keys = service_state
            .entries
            .range(RefreshKey::member_range(member_id))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in &keys {
            Self::remove_entry(&mut service_state, key);
        }
        drop(service_state);
        self.signal();
        if !keys.is_empty() {
            self.notify_progress();
        }
        !keys.is_empty()
    }

    /// Retire one resource after its own endpoint changes. A different kind's
    /// in-flight read still charges capacity until it actually finishes.
    pub fn remove_kind(&self, identity: &RefreshIdentity, kind: RefreshKind) -> bool {
        let mut service_state = self.state.lock().expect("refresh state poisoned");
        let key = RefreshKey {
            identity: identity.clone(),
            kind,
        };
        if !service_state.entries.contains_key(&key) {
            return false;
        }
        Self::remove_entry(&mut service_state, &key);
        drop(service_state);
        self.signal();
        self.notify_progress();
        true
    }

    pub fn respect_retry_after(
        &self,
        identity: &RefreshIdentity,
        kind: RefreshKind,
        delay_ms: u64,
    ) {
        self.state
            .lock()
            .expect("refresh state poisoned")
            .coordinator
            .defer_until(identity, kind, self.now_ms().saturating_add(delay_ms));
        self.signal();
    }

    /// Hosts replace this index when explicit connection groups change. Traffic
    /// can then activate linked readers without scanning the host inventory.
    pub fn set_activity_groups(&self, groups: impl IntoIterator<Item = Vec<String>>) {
        let mut index = BTreeMap::new();
        for group in groups {
            let group: Arc<[String]> = group.into();
            for member in group.iter() {
                index.insert(member.clone(), Arc::clone(&group));
            }
        }
        self.state
            .lock()
            .expect("refresh state poisoned")
            .activity_groups = index;
    }

    /// Only existing automatic quota jobs in the explicit group may run.
    /// Join a pending read and preserve provider floors and failed-read backoff.
    pub fn check_linked_quota(&self, member_id: &str) {
        let mut state = self.state.lock().expect("refresh state poisoned");
        let State {
            coordinator,
            activity_groups,
            ..
        } = &mut *state;
        let Some(group) = activity_groups.get(member_id) else {
            return;
        };
        let now = self.now_ms();
        let mut changed = false;
        for member in group.iter().filter(|id| id.as_str() != member_id) {
            for (key, entry) in coordinator
                .entries
                .range_mut(RefreshKey::member_range(member))
            {
                if key.kind == RefreshKind::Quota
                    && entry.automatic
                    && !entry.unsupported
                    && !entry.failed
                    && entry.in_flight.is_none()
                    && entry.next_due_ms.is_none_or(|due| due > now)
                {
                    entry.schedule_event(now);
                    changed = true;
                }
            }
        }
        drop(state);
        if changed {
            self.signal();
        }
    }

    pub fn set_member_active(&self, member_id: &str) {
        let mut service_state = self.state.lock().expect("refresh state poisoned");
        let State {
            coordinator,
            entries,
            activity_groups,
            ..
        } = &mut *service_state;
        let group = activity_groups.get(member_id).map(|group| group.as_ref());
        let identities = group
            .into_iter()
            .flatten()
            .map(String::as_str)
            .chain(group.is_none().then_some(member_id))
            .flat_map(|member| entries.range(RefreshKey::member_range(member)))
            .map(|(key, _)| &key.identity)
            .collect::<std::collections::BTreeSet<_>>();
        let now_ms = self.now_ms();
        let mut changed = false;
        for identity in identities {
            changed |= coordinator.set_active(identity, true, now_ms);
            if identity.member_id != member_id {
                changed |= coordinator.note_reader_demand(identity, now_ms);
            }
        }
        drop(service_state);
        if changed {
            self.signal();
        }
    }

    pub fn retain(&self, mut keep: impl FnMut(&RefreshIdentity, RefreshKind) -> bool) {
        let mut service_state = self.state.lock().expect("refresh state poisoned");
        let removed = service_state
            .entries
            .keys()
            .filter(|key| !keep(&key.identity, key.kind))
            .cloned()
            .collect::<Vec<_>>();
        for key in removed {
            Self::remove_entry(&mut service_state, &key);
        }
        drop(service_state);
        self.signal();
    }
}
