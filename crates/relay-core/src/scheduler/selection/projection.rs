//! Configured route and request projections for rotation admission.

use super::*;

impl PoolScheduler {
    pub(super) fn sync_rotation_mode(&mut self) {
        let mode = self
            .pool_routing
            .as_ref()
            .map(|policy| match policy.mode {
                crate::PoolRoutingMode::Automatic => RotationMode::Automatic,
                crate::PoolRoutingMode::SubscriptionExpiry => RotationMode::SubscriptionExpiry,
                crate::PoolRoutingMode::WeightedRoundRobin => RotationMode::WeightedRoundRobin,
                crate::PoolRoutingMode::Failover => RotationMode::Failover,
                crate::PoolRoutingMode::RoundRobin => RotationMode::RoundRobin,
                // `set_pool_routing` validates activation before storing the
                // policy. Smart is therefore a storage/import compatibility
                // value only and must never silently select a runtime mode.
                crate::PoolRoutingMode::Smart => {
                    unreachable!("legacy rotation policy reached active scheduler")
                }
            })
            .unwrap_or(RotationMode::Automatic);
        self.rotation.set_mode(mode);
    }

    pub(super) fn rotation_route_key(model: &str, operation: RotationOperation) -> String {
        format!("{}:{operation:?}", crate::model_id_key(model))
    }

    pub(super) fn rotation_candidate(
        &self,
        candidate: &RuntimeCandidate,
    ) -> Option<RotationCandidate> {
        let primary_model = candidate.models.iter().next()?.clone();
        let primary_route_key = Self::rotation_route_key(&primary_model, RotationOperation::Text);
        let mut rotation_candidate =
            RotationCandidate::new(&candidate.id, primary_route_key, primary_model);
        rotation_candidate.capacity_key = members::member_key(candidate);
        if let Some((rank, member)) = self.member_policy(candidate) {
            rotation_candidate.priority = -i32::try_from(rank).unwrap_or(i32::MAX);
            rotation_candidate.weight = member.weight;
            rotation_candidate.capacity_limit = member.max_concurrency;
        } else {
            rotation_candidate.priority = candidate.priority;
            rotation_candidate.weight = candidate.weight.clamp(1, 100);
        }
        rotation_candidate.enabled = candidate.enabled;
        rotation_candidate.draining = candidate.draining;
        let account_resources = &self.account_resources;
        rotation_candidate.quota_limits = account_resources
            .quota_limits
            .get(&candidate.id)
            .copied()
            .unwrap_or_default();
        rotation_candidate.quota_limit_evidence = candidate.quota_limit_evidence;
        if !rotation_candidate.quota_limits.is_unlimited()
            && !candidate.quota_limit_evidence.has_reported_base_quota()
            && let Some(readers) = account_resources
                .linked_quota_limit_readers
                .get(&candidate.id)
        {
            rotation_candidate
                .linked_quota_limit_readers
                .clone_from(readers);
        }
        rotation_candidate.quota_reference = account_resources
            .quota_references
            .get(&candidate.id)
            .cloned();
        rotation_candidate.keep_unknown_quota_affinity =
            self.keep_unknown_quota_affinity.contains(&candidate.id);
        rotation_candidate.siwc_plan_unreported =
            account_resources.siwc_without_plan.contains(&candidate.id);
        rotation_candidate.spend_deadline = account_resources
            .spend_deadlines
            .get(&candidate.id)
            .copied();
        rotation_candidate.routes.clear();
        rotation_candidate.route_rates.clear();
        for model in &candidate.models {
            if crate::runtime::is_image_model_id(model) {
                rotation_candidate.add_route(
                    Self::rotation_route_key(model, RotationOperation::Image),
                    model,
                    RotationOperation::Image,
                );
                continue;
            }
            rotation_candidate.add_route(
                Self::rotation_route_key(model, RotationOperation::Text),
                model,
                RotationOperation::Text,
            );
            if candidate.kind == CandidateKind::OAuthAccount
                && candidate.protocol == WireApi::Responses
            {
                rotation_candidate.add_route(
                    Self::rotation_route_key(model, RotationOperation::Compaction),
                    model,
                    RotationOperation::Compaction,
                );
            }
        }
        // Explicit, uncatalogued image IDs are request-owned routes, not saved
        // model inventory. Keep active leases across unrelated synchronization.
        if candidate.native_images {
            for lease in self
                .rotation_leases
                .values()
                .filter(|lease| lease.candidate_id == candidate.id)
            {
                if let Some(model) = lease.route_key.strip_suffix(":Image")
                    && candidate.supports_model(model)
                {
                    rotation_candidate.add_optional_route(
                        lease.route_key.clone(),
                        model,
                        RotationOperation::Image,
                    );
                }
            }
        }
        Some(rotation_candidate)
    }

    pub(super) fn sync_all_rotation_candidates(&mut self) {
        let image_model = self.projected_image_model.clone();
        for id in self.candidates.take_rotation_updates() {
            self.sync_rotation_candidate(&id, image_model.as_deref());
        }
    }

    pub(super) fn sync_rotation_candidates_for(
        &mut self,
        model: &str,
        operation: RotationOperation,
    ) {
        let image_model = (operation == RotationOperation::Image
            && crate::is_valid_model_id(model)
            && model.trim() == model
            && crate::runtime::is_image_model_id(model))
        .then_some(model);
        let previous = self.projected_image_model.as_deref();
        let same_model = match (previous, image_model) {
            (Some(previous), Some(next)) => previous.eq_ignore_ascii_case(next),
            (None, None) => true,
            _ => false,
        };
        if !same_model {
            // The request can add one explicit route; all other extra image
            // routes belong to live leases, not to saved model inventory.
            self.candidates.mark_where(|candidate| {
                candidate.native_images
                    && previous.into_iter().chain(image_model).any(|model| {
                        !candidate.models.contains(model) && candidate.supports_model(model)
                    })
            });
            self.projected_image_model = image_model.map(str::to_owned);
        }
        self.sync_all_rotation_candidates();
    }

    fn sync_rotation_candidate(&mut self, id: &str, image_model: Option<&str>) {
        let Some(candidate) = self
            .candidates
            .get(id)
            .filter(|_| !self.retired_candidates.contains(id))
        else {
            return;
        };
        let Some(mut projected) = self.rotation_candidate(candidate) else {
            self.rotation.remove(id);
            return;
        };
        if let Some(model) = image_model
            && candidate.native_images
            && candidate.supports_model(model)
        {
            projected.add_optional_route(
                Self::rotation_route_key(model, RotationOperation::Image),
                model,
                RotationOperation::Image,
            );
        }
        let auth = if candidate.health.is_eligible() {
            RotationAuthState::Ready
        } else {
            RotationAuthState::Blocked
        };
        let reset_at_ms = candidate.quota_reset_at_ms;
        let (quota, remaining) = match self.routing_quota(candidate) {
            CandidateQuota::Unknown => (RotationQuotaState::Unknown, None),
            CandidateQuota::CreditFallback => {
                (RotationQuotaState::CreditFallback { reset_at_ms }, None)
            }
            CandidateQuota::Available(0) | CandidateQuota::Exhausted => {
                (RotationQuotaState::Exhausted { reset_at_ms }, None)
            }
            CandidateQuota::Available(remaining) => {
                (RotationQuotaState::Available, Some(remaining))
            }
            CandidateQuota::Stale => (RotationQuotaState::Stale, None),
        };
        let cooldowns = candidate
            .cooldowns
            .iter()
            .filter(|(scope, _)| {
                self.cooldown_metadata
                    .get(&(id.to_owned(), (*scope).clone()))
                    .and_then(|metadata| metadata.reason)
                    != Some(CooldownReason::Transient)
            })
            .collect::<Vec<_>>();
        let rate_state = |deadline: Option<u64>| {
            deadline.map_or(RotationRateState::Ready, |not_before_ms| {
                RotationRateState::Limited { not_before_ms }
            })
        };
        let global_rate = rate_state(
            cooldowns
                .iter()
                .find_map(|(scope, at)| (scope.as_str() == "*").then_some(**at)),
        );
        let route_rates = projected
            .routes
            .iter()
            .map(|(key, route)| {
                let deadline = cooldowns
                    .iter()
                    .filter(|(scope, _)| {
                        scope.as_str() == "*" || scope.eq_ignore_ascii_case(&route.model)
                    })
                    .map(|(_, at)| **at)
                    .max();
                (key.clone(), rate_state(deadline))
            })
            .collect::<Vec<_>>();
        if self.rotation.upsert(projected).is_err() {
            self.rotation.remove(id);
            return;
        }
        let _ = self.rotation.sync_candidate_state(
            id,
            candidate.enabled,
            candidate.draining,
            auth,
            quota,
            global_rate,
        );
        let _ = self
            .rotation
            .set_quota_remaining(id, remaining, candidate.quota_updated_at_ms);
        let _ = self.rotation.set_provider_credits(
            id,
            candidate.provider_credits_micro_units,
            candidate.provider_credits_unlimited,
            candidate.provider_credits_observed_at_ms,
        );
        for (key, rate) in route_rates {
            let _ = self.rotation.sync_candidate_route_rate(id, &key, rate);
        }
    }

    pub(super) fn rotation_request(
        &self,
        request_id: Option<RotationRequestId>,
        candidate_id: Option<&str>,
        model: &str,
        operation: RotationOperation,
        allowed_candidate_ids: BTreeSet<String>,
    ) -> RotationRequest {
        let mut rotation_request = RotationRequest::new(
            request_id.unwrap_or_else(RotationEngine::next_request_id),
            Self::rotation_route_key(model, operation),
            model,
        )
        .with_operation(operation)
        .with_allowed_candidates(allowed_candidate_ids);
        if let Some(candidate_id) = candidate_id {
            rotation_request = rotation_request.with_owner(candidate_id);
        }
        rotation_request
    }

    pub(super) fn prepare_rotation_request(
        &mut self,
        selection_request: &SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> Option<RotationRequest> {
        if self.retired {
            return None;
        }
        self.sync_rotation_candidates_for(selection_request.model, operation);
        self.rotation_request_from_synced_state(selection_request, operation)
    }

    /// Build a request from a synchronized projection without rebuilding
    /// candidates between routes in a read-only catalog preview.
    pub(super) fn rotation_request_from_synced_state(
        &mut self,
        selection_request: &SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> Option<RotationRequest> {
        if self.retired {
            return None;
        }
        let affinity_candidate_id = selection_request.response_affinity_key.and_then(|key| {
            self.response_affinity
                .get(key, selection_request.now_ms)
                .map(str::to_owned)
        });
        let mut allowed_candidate_ids = BTreeSet::new();
        let mut members = BTreeMap::<_, &RuntimeCandidate>::new();
        // One physical member has one vote. Routes arrive in ID order, so
        // equal preferences keep the smallest ID without a second route set.
        for candidate in self.candidates.values() {
            if selection_request.tried.contains(&candidate.id)
                || !self.rotation_visible(
                    candidate,
                    selection_request.model,
                    selection_request.allowed_protocols,
                    selection_request.scope,
                    selection_request.now_ms,
                )
            {
                continue;
            }
            if affinity_candidate_id.is_some() {
                allowed_candidate_ids.insert(candidate.id.clone());
            }
            members
                .entry(members::identity(candidate))
                .and_modify(|preferred| {
                    if self.compare_member_routes(candidate, preferred).is_gt() {
                        *preferred = candidate;
                    }
                })
                .or_insert(candidate);
        }
        if affinity_candidate_id
            .as_deref()
            .is_some_and(|candidate_id| !allowed_candidate_ids.contains(candidate_id))
        {
            return None;
        }
        // Soft cache affinity follows the admitted physical member, not a
        // protocol alias removed by deduplication. Opaque ownership stays exact.
        let prompt_preferred = selection_request
            .prompt_affinity_key
            .and_then(|key| self.prompt_affinity.get(key, selection_request.now_ms))
            .and_then(|candidate_id| self.candidates.get(candidate_id))
            .and_then(|candidate| members.get(&members::identity(candidate)))
            .map(|candidate| candidate.id.clone());
        let mut warm_fallbacks = Vec::new();
        if let Some(key) = selection_request.prompt_affinity_key {
            for candidate_id in self
                .prompt_affinity
                .alternatives(key, selection_request.now_ms)
            {
                let Some(candidate) = self
                    .candidates
                    .get(&candidate_id)
                    .and_then(|candidate| members.get(&members::identity(candidate)))
                else {
                    continue;
                };
                if prompt_preferred.as_deref() != Some(candidate.id.as_str())
                    && !warm_fallbacks.contains(&candidate.id)
                {
                    warm_fallbacks.push(candidate.id.clone());
                }
            }
        }
        if affinity_candidate_id.is_none() {
            allowed_candidate_ids = members
                .into_values()
                .map(|candidate| candidate.id.clone())
                .collect();
        }
        let mut rotation_request = self.rotation_request(
            None,
            affinity_candidate_id.as_deref(),
            selection_request.model,
            operation,
            allowed_candidate_ids,
        );
        rotation_request.preferred = prompt_preferred;
        rotation_request.warm_fallbacks = warm_fallbacks;
        Some(rotation_request)
    }

    /// Structural eligibility. Mutable auth, quota, rate and circuits belong
    /// to RotationEngine, including their deadlines and recovery permits.
    pub(super) fn rotation_visible(
        &self,
        candidate: &RuntimeCandidate,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        self.rotation_configuration_block(candidate, model, allowed_protocols, scope, now_ms)
            .is_none()
    }

    pub(super) fn rotation_configuration_block(
        &self,
        candidate: &RuntimeCandidate,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> Option<super::super::rotation::RotationConfigurationBlock> {
        use super::super::rotation::RotationConfigurationBlock as Block;
        if self.retired {
            return Some(Block::RuntimeRetired);
        }
        if self.retired_candidates.contains(&candidate.id) {
            return Some(Block::CandidateRetired);
        }
        if self.execution_fences.contains_key(&candidate.id) {
            return Some(Block::ExecutionFence);
        }
        if !self.capability_blocks.is_empty()
            && self
                .capability_blocks
                .contains(&(candidate.id.clone(), crate::model_id_key(model)))
        {
            return Some(Block::CapabilityBlocked);
        }
        if !self.quota_reserve_allows(candidate, now_ms) {
            return Some(Block::QuotaReserve);
        }
        candidate.configuration_block(model, allowed_protocols, scope)
    }
}

impl PoolScheduler {
    pub(super) fn routing_quota_factor(&self, candidate: &RuntimeCandidate) -> u64 {
        let reserve = self
            .protected_candidate
            .as_ref()
            .filter(|(candidate_id, _)| candidate_id == &candidate.id)
            .map_or(0, |(_, reserve)| *reserve);
        match candidate.quota {
            CandidateQuota::Available(remaining) => remaining.saturating_sub(reserve),
            CandidateQuota::Unknown if reserve == 0 => 1,
            CandidateQuota::Unknown
            | CandidateQuota::CreditFallback
            | CandidateQuota::Exhausted
            | CandidateQuota::Stale => 0,
        }
    }

    pub(super) fn routing_quota(&self, candidate: &RuntimeCandidate) -> CandidateQuota {
        match candidate.quota {
            CandidateQuota::Available(_) => {
                CandidateQuota::Available(self.routing_quota_factor(candidate))
            }
            quota => quota,
        }
    }
}
