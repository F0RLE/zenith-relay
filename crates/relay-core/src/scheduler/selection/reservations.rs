use super::super::activity::SchedulerActivity;
use super::*;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ReservationId(u64);

#[derive(Clone, Debug)]
struct Reservation {
    candidate_id: String,
    member_key: String,
    model_key: String,
    lane: InFlightLane,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Reservations {
    next_id: u64,
    active: BTreeMap<ReservationId, Reservation>,
    by_candidate: SchedulerActivity,
    // The saved member cap covers every live reservation, across aliases and lanes.
    by_member: BTreeMap<String, u32>,
}

impl Reservations {
    pub(super) fn remove_idle_candidate(&mut self, candidate_id: &str) {
        debug_assert_eq!(self.by_candidate.active_request_count(candidate_id), 0);
        self.by_candidate.remove_candidate(candidate_id);
    }

    pub(super) fn activity(&self) -> &SchedulerActivity {
        &self.by_candidate
    }

    pub(super) fn member_active_count(&self, member_key: &str) -> u32 {
        self.by_member.get(member_key).copied().unwrap_or_default()
    }

    pub(super) fn active_members(&self) -> impl Iterator<Item = &String> {
        self.by_member.keys()
    }

    fn reserve(&mut self, reservation: Reservation) -> Option<ReservationId> {
        self.next_id = self.next_id.checked_add(1)?;
        let reservation_id = ReservationId(self.next_id);
        self.by_candidate.reserve(
            &reservation.candidate_id,
            &reservation.model_key,
            reservation.lane,
        );
        let count = self
            .by_member
            .entry(reservation.member_key.clone())
            .or_default();
        *count = count.saturating_add(1);
        self.active.insert(reservation_id, reservation);
        Some(reservation_id)
    }

    fn record_dispatch(&mut self, reservation_id: ReservationId) -> Option<&str> {
        let reservation = self.active.get(&reservation_id)?;
        self.by_candidate
            .record_dispatch(&reservation.candidate_id, reservation.lane);
        Some(&reservation.candidate_id)
    }

    fn release(&mut self, reservation_id: ReservationId) -> Option<Reservation> {
        let reservation = self.active.remove(&reservation_id)?;
        let released = self.by_candidate.release(
            &reservation.candidate_id,
            &reservation.model_key,
            reservation.lane,
        );
        debug_assert!(released, "active reservation has candidate activity");
        if let Some(count) = self.by_member.get_mut(&reservation.member_key) {
            *count -= 1;
            if *count == 0 {
                self.by_member.remove(&reservation.member_key);
            }
        }
        Some(reservation)
    }
}

impl PoolScheduler {
    #[cfg(test)]
    pub(crate) fn reserve_request(
        &mut self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
        image: bool,
    ) -> Option<ReservationId> {
        let operation = if image {
            RotationOperation::Image
        } else {
            RotationOperation::Text
        };
        self.reserve_request_with_operation(candidate_id, model, now_ms, operation, None, None)
    }

    #[cfg(test)]
    pub(crate) fn reserve_request_with_operation(
        &mut self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
        operation: RotationOperation,
        request_id: Option<RotationRequestId>,
        rotation_request: Option<&RotationRequest>,
    ) -> Option<ReservationId> {
        if self.retired {
            return None;
        }
        let lane = operation.into();
        let candidate = self.candidates.get(candidate_id)?;
        if !self.lane_allows(candidate, lane) {
            return None;
        }
        self.sync_rotation_candidates_for(model, operation);
        let mut prepared_rotation_request = rotation_request.cloned().unwrap_or_else(|| {
            self.rotation_request(
                request_id,
                Some(candidate_id),
                model,
                operation,
                BTreeSet::from([candidate_id.to_owned()]),
            )
        });
        if let Some(request_id) = request_id {
            prepared_rotation_request.request_id = request_id;
        }
        let rotation_lease = self
            .rotation
            .reserve(&prepared_rotation_request, now_ms)
            .ok()?;
        if rotation_lease.candidate_id != candidate_id {
            self.rotation.release_unstarted(rotation_lease.lease_id);
            return None;
        }
        self.track_reservation(rotation_lease, model, lane)
    }

    pub(super) fn track_reservation(
        &mut self,
        lease: RotationLease,
        model: &str,
        lane: InFlightLane,
    ) -> Option<ReservationId> {
        let reservation = self
            .candidates
            .get(&lease.candidate_id)
            .map(|candidate| Reservation {
                candidate_id: candidate.id.clone(),
                member_key: self.capacity_key(candidate),
                model_key: crate::model_id_key(model),
                lane,
            });
        let Some(id) = reservation.and_then(|entry| self.reservations.reserve(entry)) else {
            self.rotation.release_unstarted(lease.lease_id);
            return None;
        };
        self.rotation_leases.insert(id, lease);
        Some(id)
    }

    pub(crate) fn reservation_member_key(&self, id: ReservationId) -> Option<&str> {
        self.reservations
            .active
            .get(&id)
            .map(|reservation| reservation.member_key.as_str())
    }

    pub(super) fn record_reservation_dispatch(&mut self, reservation_id: ReservationId) {
        if let Some(candidate_id) = self.reservations.record_dispatch(reservation_id) {
            self.candidates
                .record_used(candidate_id, crate::unix_time_ms());
        }
    }

    pub(crate) fn release_reservation(&mut self, reservation_id: ReservationId) -> bool {
        if self.rotation_leases.contains_key(&reservation_id)
            && !self.release_rotation_unstarted(reservation_id)
        {
            return false;
        }
        let Some(reservation) = self.reservations.release(reservation_id) else {
            return false;
        };
        self.finalize_retired_if_idle(&reservation.candidate_id);
        true
    }
}

#[cfg(test)]
impl PoolScheduler {
    pub(crate) fn reserve(&mut self, candidate_id: &str) -> bool {
        let Some(model) = self
            .candidates
            .get(candidate_id)
            .and_then(|c| c.models.iter().next())
            .cloned()
        else {
            return false;
        };
        self.reserve_for(candidate_id, &model, 0)
    }

    pub(crate) fn reserve_for(&mut self, candidate_id: &str, model: &str, now_ms: u64) -> bool {
        self.reserve_request(candidate_id, model, now_ms, false)
            .is_some()
    }

    pub(crate) fn reserve_image_for(
        &mut self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
    ) -> bool {
        self.reserve_request(candidate_id, model, now_ms, true)
            .is_some()
    }

    pub(crate) fn release(&mut self, candidate_id: &str) -> bool {
        self.release_for(candidate_id, None)
    }

    pub(crate) fn release_for(&mut self, candidate_id: &str, model: Option<&str>) -> bool {
        self.release_test_reservation(candidate_id, model, InFlightLane::Text)
    }

    pub(crate) fn release_image_for(&mut self, candidate_id: &str, model: Option<&str>) -> bool {
        self.release_test_reservation(candidate_id, model, InFlightLane::Image)
    }

    fn release_test_reservation(
        &mut self,
        candidate_id: &str,
        model: Option<&str>,
        lane: InFlightLane,
    ) -> bool {
        let model_key = model.map(crate::model_id_key);
        let reservation_id =
            self.reservations
                .active
                .iter()
                .find_map(|(reservation_id, reservation)| {
                    (reservation.candidate_id == candidate_id
                        && reservation.lane == lane
                        && model_key
                            .as_ref()
                            .is_none_or(|model| &reservation.model_key == model))
                    .then_some(*reservation_id)
                });
        reservation_id.is_some_and(|reservation_id| self.release_reservation(reservation_id))
    }
}

impl PoolScheduler {
    pub(super) fn lane_allows(&self, candidate: &RuntimeCandidate, lane: InFlightLane) -> bool {
        if !self.member_capacity_allows(candidate) {
            return false;
        }
        if candidate.kind != CandidateKind::OAuthAccount || lane == InFlightLane::Text {
            return true;
        }
        self.in_flight_count(&candidate.id, InFlightLane::Image) < MAX_OAUTH_IMAGE_IN_FLIGHT
    }

    pub(super) fn in_flight_count(&self, candidate_id: &str, lane: InFlightLane) -> u32 {
        self.reservations
            .activity()
            .in_flight_count(candidate_id, lane)
    }

    pub(super) fn active_request_count(&self, candidate_id: &str) -> u32 {
        self.reservations
            .activity()
            .active_request_count(candidate_id)
    }

    pub(super) fn active_models_for(&self, candidate_id: &str) -> Vec<ActiveModelRuntime> {
        self.reservations
            .activity()
            .active_models_for(candidate_id)
            .into_iter()
            .map(|(model, request_count)| ActiveModelRuntime {
                model,
                request_count,
            })
            .collect()
    }

    pub(crate) fn runtime_activity_for(
        &self,
        candidate_id: &str,
    ) -> (u32, u32, Vec<ActiveModelRuntime>) {
        (
            self.in_flight_count(candidate_id, InFlightLane::Text),
            self.active_request_count(candidate_id),
            self.active_models_for(candidate_id),
        )
    }

    pub(super) fn dispatch_count(&self, candidate_id: &str, lane: InFlightLane) -> u64 {
        self.reservations
            .activity()
            .dispatch_count(candidate_id, lane)
    }
}
