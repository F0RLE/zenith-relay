use super::super::GatewayRuntime;
use super::*;
use crate::scheduler::rotation::RotationOperation;
use crate::scheduler::{AdmissionMiss, SelectionQuery};
use crate::usage::RouteReservationDiagnostics;
use std::time::Instant;

impl GatewayRuntime {
    pub(crate) async fn select_and_reserve_route(
        &self,
        route: AdmissionRoute<'_>,
        prompt_affinity_key: Option<&str>,
        now_ms: u64,
        budget: &SharedRequestBudget,
    ) -> Option<(Selection, CandidateLease)> {
        self.select_and_reserve_route_observed(route, prompt_affinity_key, now_ms, budget, None)
            .await
    }

    pub(crate) async fn select_and_reserve_route_observed(
        &self,
        route: AdmissionRoute<'_>,
        prompt_affinity_key: Option<&str>,
        now_ms: u64,
        budget: &SharedRequestBudget,
        mut timing: Option<&mut RouteReservationDiagnostics>,
    ) -> Option<(Selection, CandidateLease)> {
        if let (Some(key), Some(store)) = (
            route.response_affinity,
            self.response_affinity_store.as_ref(),
        ) {
            let started = timing.as_ref().map(|_| Instant::now());
            let cached = self.lock_scheduler().has_response_affinity(key, now_ms);
            if !cached && let Ok(Some(binding)) = store.find(key, now_ms) {
                self.lock_scheduler().restore_response_affinity(
                    binding.key,
                    &binding.candidate_id,
                    binding.expires_at_ms,
                    now_ms,
                );
            }
            if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
                stats.response_restore_ms = Some(start.elapsed().as_millis() as u64);
            }
        }
        if let Some(key) = prompt_affinity_key {
            let started = timing.as_ref().map(|_| Instant::now());
            self.restore_prompt_affinity_from_store(key, now_ms);
            if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
                stats.prompt_restore_ms = Some(start.elapsed().as_millis() as u64);
            }
        }
        let mut request = AdmissionRequest::for_route(route, prompt_affinity_key, budget);
        let mut now_ms = now_ms;
        let pacing = budget.repeated_tpm_not_before().is_some();
        request.retry = budget.retry_candidate();
        if pacing || request.retry.is_some() {
            // These waits can precede the first regular admission projection.
            self.inspect_admission(&request, now_ms, |scheduler, query, _| {
                scheduler.pin_supply_before_wait(query)
            });
        }
        if pacing {
            if !self.wait_for_repeated_tpm(&request).await {
                return None;
            }
            now_ms = crate::unix_time_ms();
            request.retry = budget.retry_candidate();
        }
        let started = timing.as_ref().map(|_| Instant::now());
        let result = match self
            .retry_preferred_candidate(&request, timing.as_deref_mut())
            .await
        {
            Ok(None) => {
                request.retry = None;
                request.attempted_members = budget.attempted_members();
                self.admit_observed(&request, now_ms, timing.as_deref_mut())
                    .await
            }
            Ok(selected) => selected,
            Err(()) => None,
        };
        if let (Some(stats), Some(start)) = (timing, started) {
            stats.admission_ms = Some(start.elapsed().as_millis() as u64);
        }
        result
    }

    pub(in crate::runtime) fn try_reserve_admission(
        &self,
        request: &AdmissionRequest,
        now_ms: u64,
    ) -> std::result::Result<(Selection, CandidateLease), AdmissionMiss> {
        let debug_sink = self
            .rotation_debug
            .as_ref()
            .and_then(|sink| sink.epoch().map(|epoch| (sink, epoch)));
        let mut capture = None;
        let diagnostics = debug_sink.is_some() || self.diagnostics_enabled();
        let reserved = request.budget.with_budget(|budget| {
            self.reserve_with_budget(
                request,
                now_ms,
                budget,
                debug_sink.as_ref().map(|_| &mut capture),
                diagnostics,
            )
        });
        if let (Some((sink, epoch)), Some(mut capture)) = (debug_sink, capture) {
            capture.set_request_id(request.budget.request_id());
            capture.reserved = reserved.is_ok();
            sink.submit(epoch, capture);
        }
        reserved
    }

    fn reserve_with_budget(
        &self,
        request: &AdmissionRequest,
        now_ms: u64,
        state: &mut crate::RotationRequestBudget,
        capture: Option<&mut Option<crate::RotationDebugCapture>>,
        diagnostics: bool,
    ) -> std::result::Result<(Selection, CandidateLease), AdmissionMiss> {
        let AdmissionRequest {
            key,
            model,
            protocols: allowed_protocols,
            response_affinity,
            prompt_affinity,
            operation,
            budget,
            retry,
            ..
        } = request;
        let operation = *operation;
        let response_affinity_key = response_affinity.as_deref();
        let prompt_affinity_key = prompt_affinity.as_deref();
        let request_id = state.request_id();
        if !state.can_dispatch() {
            return Err(AdmissionMiss::Unavailable);
        }
        // Keep the dispatch lock order: budget, principal, authorization, scheduler.
        let scope = key.scope_read();
        let retry_authorization = retry
            .as_ref()
            .and_then(|candidate| candidate.token_revision.as_ref())
            .map(crate::accounts::TokenDispatchRevision::guard);
        if retry_authorization.as_ref().is_some_and(Option::is_none) {
            return Err(AdmissionMiss::Unavailable);
        }
        // Live principal scope stays locked through selection and reservation.
        let mut scheduler = self.lock_scheduler();
        let hidden = crate::poison::read(&self.model_state.hidden_models);
        if hidden.contains(&crate::model_id_key(model)) {
            return Err(AdmissionMiss::Unavailable);
        }
        let query = request.selection(scope.candidates(), now_ms, state);
        let reserved =
            scheduler.reserve_for_admission(&query, operation, request_id, capture, diagnostics);
        reserved.map(|(selection, reservation_id)| {
            let image_bridge_revision = (operation == RotationOperation::Image)
                .then(|| self.account_state.executors.get(&selection.candidate_id))
                .flatten()
                .map(|account| {
                    let revision = account.image_bridge_revision.clone();
                    let captured = revision.load(Ordering::Acquire);
                    (revision, captured)
                });
            let lease = CandidateLease {
                scheduler: self.scheduler.clone(),
                hidden_models: self.model_state.hidden_models.clone(),
                availability: self.candidate_availability.clone(),
                candidate_id: selection.candidate_id.clone(),
                siwc_text: operation == RotationOperation::Text
                    && self.is_siwc_account(&selection.candidate_id),
                candidate_permission_revision: scheduler
                    .candidate_permission_revision(&selection.candidate_id),
                member_key: scheduler
                    .reservation_member_key(reservation_id)
                    .expect("a reserved candidate has a physical member")
                    .to_owned(),
                reservation_id,
                principal_access: key.access.clone(),
                principal_scope_revision: scope.revision(),
                model: model.to_owned(),
                allowed_protocols: allowed_protocols.to_vec(),
                response_owner: response_affinity_key
                    .filter(|_| selection.response_affinity_hit)
                    .map(|key| {
                        let (owner, revision) = scheduler
                            .response_affinity_binding(key, now_ms)
                            .expect("reserved response owner is still bound");
                        debug_assert_eq!(owner, selection.candidate_id);
                        (key.to_owned(), revision)
                    }),
                prompt_owner: prompt_affinity_key.map(|key| {
                    let revision = scheduler
                        .prompt_affinity_binding(key, now_ms)
                        .map(|(_, revision)| revision);
                    (key.to_owned(), revision)
                }),
                image_bridge_revision,
                rotation_budget: budget.clone(),
                dispatched_attempt: Mutex::default(),
                retry_token_revision: retry
                    .as_ref()
                    .and_then(|candidate| candidate.token_revision.clone()),
                rotation_started: AtomicBool::new(false),
                rotation_settled: AtomicBool::new(false),
                activity_callback: self.activity_callback.clone(),
                activity_runtime_id: self.activity_runtime_id,
                activity_revision: self.activity_revision.clone(),
                released: AtomicBool::new(false),
            };
            (selection, lease)
        })
    }

    pub(in crate::runtime) fn admission_activity(
        &self,
        selection: &Selection,
        lease: &CandidateLease,
        request: &AdmissionRequest,
        now_ms: u64,
        mut timing: Option<&mut RouteReservationDiagnostics>,
    ) {
        let started = timing.as_ref().map(|_| Instant::now());
        lease.publish_activity();
        if let (Some(stats), Some(start)) = (timing.as_deref_mut(), started) {
            stats.publish_activity_ms = Some(start.elapsed().as_millis() as u64);
        }
        if let Some(key) = &request.response_affinity
            && selection.response_affinity_hit
        {
            let started = timing.as_ref().map(|_| Instant::now());
            self.persist_response_affinity(
                key,
                &selection.candidate_id,
                now_ms,
                Some(lease),
                timing.as_deref_mut().map(|stats| &mut stats.owner_store),
            );
            if let (Some(stats), Some(start)) = (timing, started) {
                stats.owner_refresh_ms = Some(start.elapsed().as_millis() as u64);
            }
        }
    }

    pub(in crate::runtime) fn recovery_retry_at(
        &self,
        route: AdmissionRoute<'_>,
        now_ms: u64,
        budget: &SharedRequestBudget,
    ) -> Option<u64> {
        self.inspect_admission(
            &AdmissionRequest::for_route(route, None, budget),
            now_ms,
            PoolScheduler::recovery_retry_at_for,
        )
    }

    pub(crate) fn earliest_retry_at(&self, route: AdmissionRoute<'_>, now_ms: u64) -> Option<u64> {
        self.inspect_availability(route, now_ms, PoolScheduler::earliest_retry_at_for)
    }

    pub(crate) fn all_applicable_cooldown(
        &self,
        route: AdmissionRoute<'_>,
        now_ms: u64,
    ) -> Option<(u64, CooldownReason)> {
        self.inspect_availability(route, now_ms, PoolScheduler::all_applicable_cooldown_for)
    }

    fn inspect_availability<T>(
        &self,
        route: AdmissionRoute<'_>,
        now_ms: u64,
        check: impl FnOnce(&mut PoolScheduler, SelectionQuery<'_>, RotationOperation) -> T,
    ) -> T {
        let scope = route.key.scope_snapshot();
        check(
            &mut self.lock_scheduler(),
            route.selection(&scope, None, now_ms).into(),
            route.operation,
        )
    }
}
