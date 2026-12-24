use super::*;
use crate::scheduler::refresh::QuotaReaderSchedule;

impl<T: Send + Sync + 'static> RefreshService<T> {
    pub fn register<F>(
        self: &Arc<Self>,
        registration: RefreshRegistration,
        work: F,
    ) -> Result<(), RefreshWaitError>
    where
        F: Fn(RefreshJob) -> BoxFuture<'static, RefreshResult<T>> + Send + Sync + 'static,
    {
        self.register_with_reader(registration, None, work)
    }

    pub fn register_with_reader<F>(
        self: &Arc<Self>,
        registration: RefreshRegistration,
        reader: Option<QuotaReaderSchedule>,
        work: F,
    ) -> Result<(), RefreshWaitError>
    where
        F: Fn(RefreshJob) -> BoxFuture<'static, RefreshResult<T>> + Send + Sync + 'static,
    {
        let mut refresh_state = self.state.lock().expect("refresh state poisoned");
        if refresh_state.stopped {
            return Err(RefreshWaitError::Stopped);
        }
        let key = RefreshKey {
            identity: registration.identity,
            kind: registration.kind,
        };
        // Each member and kind has one registered revision. Superseded
        // running jobs still own capacity in the coordinator until completion.
        let previous = refresh_state
            .entries
            .range(RefreshKey::member_range(&key.identity.member_id))
            .map(|(registered, _)| registered)
            .find(|registered| registered.kind == key.kind);
        let is_new = previous != Some(&key);
        if let Some(previous) = previous.filter(|_| is_new) {
            if previous.identity.auth_revision > key.identity.auth_revision
                || previous.identity.config_revision > key.identity.config_revision
            {
                return Err(RefreshWaitError::Stale);
            }
            let obsolete = previous.clone();
            Self::remove_entry(&mut refresh_state, &obsolete);
        }
        let now_ms = self.now_ms();
        refresh_state
            .coordinator
            .set_active(&key.identity, registration.active, now_ms);
        if !refresh_state.coordinator.register_origin(
            key.identity.clone(),
            key.kind,
            registration.origin,
            now_ms,
            registration.active,
            is_new && registration.due_now && registration.automatic,
        ) {
            return Err(RefreshWaitError::Full);
        }
        // Do not clear an already pending manual request during reconciliation.
        let has_pending_result = refresh_state
            .entries
            .get(&key)
            .is_some_and(|refresh_entry| refresh_entry.completion_sender.is_some());
        let activated = refresh_state.coordinator.set_automatic(
            &key.identity,
            key.kind,
            registration.automatic,
        );
        if key.kind == RefreshKind::Quota {
            let entry = refresh_state
                .coordinator
                .entries
                .get_mut(&key)
                .expect("registered quota");
            entry.configure_reader(
                reader,
                (is_new || activated) && registration.due_now,
                now_ms,
            );
        }
        if activated && registration.due_now && reader.is_none() {
            refresh_state
                .coordinator
                .schedule_event(&key.identity, key.kind, now_ms);
        }
        if has_pending_result {
            refresh_state
                .coordinator
                .request_now(&key.identity, key.kind, now_ms);
        }
        let work: Work<T> = Arc::new(work);
        refresh_state
            .entries
            .entry(key)
            .and_modify(|refresh_entry| refresh_entry.work = work.clone())
            .or_insert(Entry {
                work,
                completion_sender: None,
                cached: None,
            });
        drop(refresh_state);
        self.start();
        self.signal();
        Ok(())
    }

    /// Change the next periodic interval only for the job that committed
    /// the observation. A newer passive observation wins over an older read.
    pub fn quota_observed(&self, job: &RefreshJob, quota: &crate::quota::QuotaSnapshot) {
        let mut state = self.state.lock().expect("refresh state poisoned");
        let key = RefreshKey {
            identity: job.identity.clone(),
            kind: RefreshKind::Quota,
        };
        if let Some(entry) = state.coordinator.entries.get_mut(&key)
            && entry.in_flight == Some(job.id)
            && entry.passive_during_job_due_ms.is_none()
        {
            entry.low_quota =
                super::super::reader::low_quota(quota.standard_remaining_basis_points());
        }
    }

    /// The owning job supplies its committed windows before completion
    /// calculates the next periodic deadline and wakes the runner.
    pub fn reader_observed(&self, job: &RefreshJob, schedule: QuotaReaderSchedule) {
        let mut state = self.state.lock().expect("refresh state poisoned");
        let key = RefreshKey {
            identity: job.identity.clone(),
            kind: RefreshKind::Quota,
        };
        if let Some(entry) = state.coordinator.entries.get_mut(&key)
            && entry.in_flight == Some(job.id)
        {
            entry.reader_observed(schedule, self.now_ms());
        }
    }
}
