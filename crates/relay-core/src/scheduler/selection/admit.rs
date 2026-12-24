use super::super::activity::SchedulerActivity;
use super::super::rotation::{CandidateBlockReason, RotationSelection, RotationSelectionReason};
use super::*;

impl PoolScheduler {
    pub fn select(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.preview_selection(&request.into(), RotationOperation::Text, None, false)
    }

    #[cfg(test)]
    pub(crate) fn select_image(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.preview_selection(&request.into(), RotationOperation::Image, None, false)
    }

    #[cfg(test)]
    pub(crate) fn select_compaction(&mut self, request: SelectionRequest<'_>) -> Option<Selection> {
        self.preview_selection(&request.into(), RotationOperation::Compaction, None, false)
    }

    #[cfg(test)]
    pub(crate) fn select_with_rotation_capture(
        &mut self,
        request: SelectionRequest<'_>,
        operation: RotationOperation,
        capture: Option<&mut Option<RotationDebugCapture>>,
    ) -> Option<Selection> {
        self.preview_selection(&request.into(), operation, capture, true)
    }

    fn preview_selection(
        &mut self,
        query: &SelectionQuery<'_>,
        operation: RotationOperation,
        capture: Option<&mut Option<RotationDebugCapture>>,
        diagnostics_enabled: bool,
    ) -> Option<Selection> {
        let prepared = self.prepare_selection(query, operation, capture, drop)?;
        let (rotation, evidence) = self.selection_parts(diagnostics_enabled);
        let selected = rotation.select(&prepared, query.request.now_ms)?;
        let diagnostics = evidence.describe(rotation, &prepared, query, &selected)?;
        Some(selection(selected, prepared, diagnostics))
    }

    pub(crate) fn reserve_for_admission(
        &mut self,
        query: &SelectionQuery<'_>,
        operation: RotationOperation,
        request_id: RotationRequestId,
        capture: Option<&mut Option<RotationDebugCapture>>,
        diagnostics_enabled: bool,
    ) -> Result<(Selection, ReservationId), AdmissionMiss> {
        let mut occupied = Vec::new();
        let Some(mut prepared) =
            self.prepare_selection(query, operation, capture, |id| occupied.push(id))
        else {
            return Err(AdmissionMiss::Unavailable);
        };
        prepared.request_id = request_id;
        let now_ms = query.request.now_ms;
        let (rotation, evidence) = self.selection_parts(diagnostics_enabled);
        let reserved = rotation.reserve_observed(&prepared, now_ms, |engine, selected| {
            evidence.describe(engine, &prepared, query, selected)
        });
        if let Ok((lease, selected, diagnostics)) = reserved
            && let Some(id) = self.track_reservation(lease, query.request.model, operation.into())
        {
            // A mixed first choice is not permission to turn a lost account
            // reservation into a paid retry, even before transport starts.
            if let Some(boundary) = query.account_only
                && self.rotate_mixed_supply
                && self.automatic_account_boundary()
                && self
                    .candidates
                    .get(&selected.candidate_id)
                    .is_some_and(|candidate| candidate.supply_class() == SupplyClass::Subscription)
            {
                boundary.set(true);
            }
            return Ok((selection(selected, prepared, diagnostics), id));
        }
        // Closed lanes are still eligible to wait. Restore the same candidates
        // without re-running scope, affinity or retry-target projection.
        if let Some(allowed) = &mut prepared.allowed_candidates {
            allowed.extend(occupied);
        }
        Err(self.projected_capacity_wait(&prepared, now_ms, false))
    }

    fn prepare_selection(
        &mut self,
        query: &SelectionQuery<'_>,
        operation: RotationOperation,
        capture: Option<&mut Option<RotationDebugCapture>>,
        removed: impl FnMut(String),
    ) -> Option<RotationRequest> {
        let mut prepared = self.prepare_rotation_request(query, operation);
        if let Some(projected) = &mut prepared {
            self.retain_free_lanes(projected, removed);
        }
        if let Some(capture) = capture {
            *capture = Some(self.capture_rotation(query, prepared.as_ref(), operation));
        }
        prepared
    }

    fn selection_parts(&mut self, detailed: bool) -> (&mut RotationEngine, SelectionEvidence<'_>) {
        (
            &mut self.rotation,
            SelectionEvidence {
                candidates: &self.candidates,
                activity: self.reservations.activity(),
                prompt_affinity: &self.prompt_affinity,
                detailed,
            },
        )
    }
}

fn selection(
    selected: RotationSelection,
    request: RotationRequest,
    diagnostics: RoutingDiagnostics,
) -> Selection {
    Selection {
        candidate_id: selected.candidate_id,
        response_affinity_hit: request.owner.is_some(),
        half_open_probe: selected.recovery,
        diagnostics,
        #[cfg(test)]
        rotation_request: request,
    }
}

struct SelectionEvidence<'a> {
    candidates: &'a CandidateRegistry,
    activity: &'a SchedulerActivity,
    prompt_affinity: &'a AffinityCache,
    detailed: bool,
}

impl SelectionEvidence<'_> {
    fn describe(
        &self,
        rotation: &RotationEngine,
        prepared: &RotationRequest,
        query: &SelectionQuery<'_>,
        selected: &RotationSelection,
    ) -> Option<RoutingDiagnostics> {
        let id = &selected.candidate_id;
        let candidate = self.candidates.get(id)?;
        let lane = prepared.operation.into();
        let now_ms = query.request.now_ms;
        let route_latency = self.detailed.then(|| {
            rotation.latency_diagnostics(id, &prepared.route_key, prepared.reasoning, now_ms)
        });
        let cache_affinity = query
            .request
            .prompt_affinity_key
            .filter(|_| self.detailed)
            .and_then(|key| {
                let preferred = prepared.preferred.as_deref().or_else(|| {
                    self.prompt_affinity
                        .get_with_expiry(key, now_ms)
                        .map(|(id, _)| id)
                });
                let mut evidence =
                    rotation.locality_diagnostics(prepared, preferred, selected, now_ms)?;
                if evidence.owner_block_reason == Some(CandidateBlockReason::NotAllowed)
                    && preferred.is_some_and(|id| query.excludes_tried(rotation, id))
                {
                    evidence.owner_block_reason = Some(CandidateBlockReason::AlreadyTried);
                }
                Some(evidence)
            });
        let (remaining, origin, freshness) =
            rotation.quota_evidence(rotation.candidate(id)?, &prepared.model, now_ms);
        let connection_method = match candidate.key_access {
            Some(crate::providers::keys::KeyAccess {
                connector: crate::providers::keys::KeyConnector::Partner(provider),
                ..
            }) if provider.browser() => ConnectionMethod::OAuthAccount,
            Some(access)
                if matches!(
                    access.connector,
                    crate::providers::keys::KeyConnector::Partner(_)
                ) =>
            {
                ConnectionMethod::DeviceAuthorization
            }
            Some(access) if access.connector.subscription() => ConnectionMethod::SubscriptionKey,
            Some(access) if access.connector == crate::providers::keys::KeyConnector::Vertex => {
                ConnectionMethod::ServiceAccount
            }
            Some(access) if access.grant_expires_at_ms.is_some() => {
                ConnectionMethod::DeviceAuthorization
            }
            Some(_) => ConnectionMethod::ApiKey,
            None if candidate.kind == CandidateKind::OAuthAccount => ConnectionMethod::OAuthAccount,
            None => ConnectionMethod::CompatibleSource,
        };
        Some(RoutingDiagnostics {
            reason: selection_reason(rotation, prepared, selected),
            recovery_probe: selected.recovery.then(|| {
                if rotation.internal_close_probe(id, &prepared.route_key, now_ms) {
                    RecoveryProbe::SiwcInternalClose
                } else {
                    RecoveryProbe::Circuit
                }
            }),
            attempt_transition: None,
            eligible_candidates: selected.eligible_candidates,
            quota_remaining_basis_points: remaining,
            connector: candidate.key_access.map(|access| access.connector),
            connection_method: Some(connection_method),
            quota_origin: origin,
            quota_freshness: Some(freshness),
            in_flight_before: self.activity.in_flight_count(id, lane),
            dispatches_before: self.activity.dispatch_count(id, lane),
            endpoint_kind: None,
            upstream_response_model: None,
            images: None,
            transport: None,
            cache_context: None,
            cache_affinity,
            attempt_outcome: None,
            request_timing: None,
            route_latency,
            provider_backoff: None,
        })
    }
}

fn selection_reason(
    rotation: &RotationEngine,
    request: &RotationRequest,
    selected: &RotationSelection,
) -> SelectionReason {
    use RotationSelectionReason as Reason;
    let has_owner = request.owner.is_some();
    if !has_owner
        && !selected.recovery
        && rotation.mode().is_adaptive()
        && (request.preferred.as_deref() == Some(selected.candidate_id.as_str())
            || request.warm_fallbacks.contains(&selected.candidate_id))
    {
        return SelectionReason::PromptCacheAffinity;
    }
    match selected.reason {
        Reason::HardOwner if has_owner => SelectionReason::ResponseAffinity,
        Reason::LeastLoaded => SelectionReason::ParallelLoad,
        Reason::QuotaHeadroom => SelectionReason::QuotaHeadroom,
        Reason::ProviderCredits => SelectionReason::ProviderCredits,
        Reason::SubscriptionExpiry => SelectionReason::SubscriptionExpiry,
        Reason::ResourcePace => SelectionReason::ResourcePace,
        Reason::Stability => SelectionReason::Stability,
        Reason::PurchaseCost => SelectionReason::PurchaseCost,
        Reason::ManualPriority => SelectionReason::ManualPriority,
        Reason::WeightedRotation => SelectionReason::FairRotation,
        Reason::Recovery => SelectionReason::RecoveryProbe,
        Reason::HardOwner | Reason::OnlyEligible => SelectionReason::OnlyEligible,
    }
}
