//! Configured route and request projections for rotation admission.

use super::*;
use crate::PoolSupply;

impl PoolScheduler {
    pub(super) fn sync_rotation_mode(&mut self) {
        let mode = self
            .pool_routing
            .as_ref()
            .map(|policy| {
                policy
                    .mode
                    .runtime_mode()
                    .expect("legacy rotation policy reached active scheduler")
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
        rotation_candidate.capacity_key = self.capacity_key(candidate);
        let conservative_account = self.conservative_account(candidate);
        if let Some((rank, member)) = self.member_policy(candidate) {
            rotation_candidate.priority = -i32::try_from(rank).unwrap_or(i32::MAX);
            rotation_candidate.weight = member.weight;
            rotation_candidate.capacity_limit = member.max_concurrency;
            rotation_candidate.requests_per_minute = member.requests_per_minute;
        } else {
            rotation_candidate.priority = candidate.priority;
            rotation_candidate.weight = candidate.weight.clamp(1, 100);
        }
        if conservative_account {
            rotation_candidate.capacity_limit = 1;
        }
        if let Some(behavior) = candidate.behavior {
            rotation_candidate.max_concurrency = u32::from(behavior.max_concurrency);
            rotation_candidate.requests_per_minute = [
                rotation_candidate.requests_per_minute,
                behavior.requests_per_minute,
            ]
            .into_iter()
            .filter(|n| *n != 0)
            .min()
            .unwrap_or_default();
            rotation_candidate.jitter_ms = behavior.jitter_ms;
            rotation_candidate.cooldown_ms = behavior.cooldown_ms;
            rotation_candidate.session_affinity = behavior.session_affinity;
        }
        rotation_candidate.enabled = candidate.enabled;
        rotation_candidate.draining = candidate.draining;
        if let Some(access) = candidate.key_access {
            rotation_candidate.grant_expires_at_ms = access.grant_expires_at_ms;
            rotation_candidate.provider_budget = crate::quota::ProviderBudget {
                quota: candidate.provider_quota.clone(),
                reserve_basis_points: access.reserve_basis_points,
            };
        }
        let account_resources = &self.account_resources;
        let mut quota_limits = account_resources
            .quota_limits
            .get(&candidate.id)
            .copied()
            .unwrap_or_default();
        if conservative_account {
            quota_limits =
                quota_limits.with_upper_bound(crate::quota::CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS);
        }
        rotation_candidate.quota_limits = quota_limits;
        rotation_candidate.quota_limit_evidence = candidate.quota_limit_evidence;
        if !candidate.quota_limit_evidence.has_reported_base_quota()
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
        let (quota, remaining) = match candidate.quota {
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
        let rate_state = |deadline: Option<u64>| {
            deadline.map_or(RotationRateState::Ready, |not_before_ms| {
                RotationRateState::Limited { not_before_ms }
            })
        };
        let global_rate = rate_state(candidate.cooldowns.get("*").copied());
        let route_rates = projected
            .routes
            .iter()
            .map(|(key, route)| {
                let deadline = candidate
                    .cooldowns_for_model(&route.model)
                    .map(|(_, at)| at)
                    .max();
                (key.clone(), rate_state(deadline))
            })
            .collect::<Vec<_>>();
        let origin = candidate
            .key_access
            .and_then(|access| access.connector.plan_counter());
        if self
            .rotation
            .upsert_with_counter(projected, origin)
            .is_err()
        {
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
        // Native token counting shares text-route admission, not generation health.
        let operation = match operation {
            RotationOperation::Metadata => RotationOperation::Text,
            operation => operation,
        };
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
        query: &SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> Option<RotationRequest> {
        if self.retired {
            return None;
        }
        self.sync_rotation_candidates_for(query.request.model, operation);
        self.rotation_request_from_synced_state(query, operation)
    }

    /// Build a request from a synchronized projection without rebuilding
    /// candidates between routes in a read-only catalog preview.
    pub(super) fn rotation_request_from_synced_state(
        &mut self,
        query: &SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> Option<RotationRequest> {
        if self.retired {
            return None;
        }
        let selection_request = &query.request;
        let supply = self.admission_supply(query);
        let candidates = query
            .retry
            .is_none()
            .then(|| self.candidates.for_model(selection_request.model));
        let retry_candidate = if let Some(retry) = query.retry {
            let id = self.matching_retry_id(retry, selection_request.model)?;
            Some(self.candidates.get(id)?)
        } else {
            None
        };
        let affinity_candidate_id = selection_request.response_affinity_key.and_then(|key| {
            self.response_affinity
                .get(key, selection_request.now_ms)
                .map(str::to_owned)
        });
        let mut allowed_candidate_ids = BTreeSet::new();
        let mut members = BTreeMap::<_, &RuntimeCandidate>::new();
        // One physical member has one vote. Routes arrive in ID order, so
        // equal preferences keep the smallest ID without a second route set.
        for candidate in candidates.into_iter().flatten().chain(retry_candidate) {
            if query.excludes_supply(supply, candidate.supply_class())
                || query.excludes_tried(&self.rotation, &candidate.id)
                || !self.rotation_visible(
                    candidate,
                    selection_request.model,
                    selection_request.allowed_protocols,
                    selection_request.scope,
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
            .filter(|candidate| self.session_affinity_enabled(candidate))
            .and_then(|candidate| members.get(&members::identity(candidate)))
            .map(|candidate| candidate.id.clone());
        let mut warm_fallbacks = Vec::new();
        let mut measured_fallbacks = Vec::new();
        let allow_cache_priority = query.initial_unowned_text(operation);
        if let Some(key) = selection_request.prompt_affinity_key {
            for (candidate_id, units) in self
                .prompt_affinity
                .warm_reads(key, selection_request.now_ms)
            {
                let Some(candidate) = self
                    .candidates
                    .get(candidate_id)
                    .filter(|candidate| self.session_affinity_enabled(candidate))
                    .and_then(|candidate| members.get(&members::identity(candidate)))
                else {
                    continue;
                };
                if prompt_preferred.as_deref() == Some(candidate.id.as_str()) {
                    continue;
                }
                if allow_cache_priority && candidate_id == candidate.id && units > 0 {
                    measured_fallbacks.push(candidate.id.clone());
                }
                if !warm_fallbacks.contains(&candidate.id) {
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
        if let (Some(key), Some(id)) = (selection_request.prompt_affinity_key, &prompt_preferred) {
            rotation_request.cache_read_units =
                self.prompt_affinity
                    .read_units(key, id, selection_request.now_ms);
        }
        // Tried routes and members were already filtered above. The engine
        // cannot infer a first dispatch from its own empty `tried` set here.
        rotation_request.allow_cache_priority = allow_cache_priority;
        rotation_request.retry_wave = query.retry_wave();
        rotation_request.preferred = prompt_preferred;
        rotation_request.reasoning = query.reasoning;
        rotation_request.work = query.work;
        rotation_request.warm_fallbacks = warm_fallbacks;
        rotation_request.measured_fallbacks = measured_fallbacks;
        Some(rotation_request)
    }

    pub(crate) fn matching_retry_id<'a>(
        &self,
        retry: &'a RetryCandidate,
        model: &str,
    ) -> Option<&'a str> {
        (retry.model == model
            && self.candidate_permission_revision(&retry.candidate_id) == retry.permission_revision)
            .then_some(retry.candidate_id.as_str())
    }

    pub(super) fn automatic_account_boundary(&self) -> bool {
        self.rotation.mode() == RotationMode::Automatic
            && self
                .pool_routing
                .as_ref()
                .is_none_or(|policy| policy.supply == PoolSupply::Mixed)
    }

    fn admission_supply(&self, query: &SelectionQuery<'_>) -> Option<SupplyClass> {
        let request = &query.request;
        let supply = self.allowed_supply(
            request.model,
            request.allowed_protocols,
            request.scope,
            request.now_ms,
        );
        // Pin before checking capacity, affinity, quota or availability. A
        // later policy change cannot turn a wait into consent to buy API use.
        if let Some(boundary) = query.account_only
            && supply == Some(SupplyClass::Subscription)
            && self.automatic_account_boundary()
        {
            boundary.set(true);
        }
        supply
    }

    pub(crate) fn pin_supply_before_wait(&self, query: SelectionQuery<'_>) {
        self.admission_supply(&query);
    }

    /// Decide the supply kind before retry, capacity and affinity. Temporary
    /// unavailability is neither absence of an account nor proof of exhaustion.
    pub(super) fn allowed_supply(
        &self,
        model: &str,
        protocols: &[WireApi],
        scope: &CandidateScope,
        now: u64,
    ) -> Option<SupplyClass> {
        let supply = self
            .pool_routing
            .as_ref()
            .map_or(PoolSupply::Mixed, |p| p.supply);
        let matches_scope = |candidate: &RuntimeCandidate| {
            candidate.supply_class() == SupplyClass::Subscription
                && !candidate.draining
                && !self.retired_candidates.contains(&candidate.id)
                && candidate
                    .model_scope_block(model, protocols, scope)
                    .is_none()
        };
        let accounts = || {
            self.candidates.for_model(model).filter(|candidate| {
                (candidate.enabled
                    || self
                        .account_resources
                        .configured_accounts
                        .contains(&candidate.id))
                    && matches_scope(candidate)
            })
        };
        let unavailable = || {
            self.account_resources
                .unavailable_accounts
                .values()
                .any(matches_scope)
        };
        match supply {
            PoolSupply::Mixed if !self.rotate_mixed_supply && self.automatic_account_boundary() => {
                Some(if accounts().next().is_some() || unavailable() {
                    SupplyClass::Subscription
                } else {
                    SupplyClass::Metered
                })
            }
            PoolSupply::Mixed => None,
            PoolSupply::AccountsOnly => Some(SupplyClass::Subscription),
            PoolSupply::ApiOnly => Some(SupplyClass::Metered),
            PoolSupply::QuotaFallback => {
                let mut accounts = accounts().peekable();
                let exhausted = accounts.peek().is_some()
                    && !unavailable()
                    && accounts.all(|account| {
                        account.enabled
                            && account.secret_available
                            && account.health.is_eligible()
                            && !self.execution_fences.contains_key(&account.id)
                            && self.confirmed_exhaustion(account, model, now)
                    });
                Some(if exhausted {
                    SupplyClass::Metered
                } else {
                    SupplyClass::Subscription
                })
            }
        }
    }

    fn confirmed_exhaustion(&self, account: &RuntimeCandidate, model: &str, now: u64) -> bool {
        use crate::quota::{AccountQuotaLimits, AccountQuotaWindow};
        // A stricter runtime freshness policy also fences paid dispatch. A
        // longer display lifetime must never extend the purchase window.
        let ttl = self.quota_stale_after_ms.min(QUOTA_STALE_AFTER_MS);
        if account.key_access.is_some() {
            return account
                .provider_quota
                .reading(model, now, ttl, 0)
                .confirmed_empty;
        }
        match account.quota {
            CandidateQuota::Exhausted | CandidateQuota::Available(0) => {
                AccountQuotaWindow::ALL.into_iter().any(|window| {
                    account
                        .quota_limit_evidence
                        .spend_window(window, AccountQuotaLimits::default(), now, ttl)
                        .is_some_and(|(remaining, _, reset)| remaining == 0 && reset > now)
                })
            }
            CandidateQuota::Unknown if !account.quota_limit_evidence.has_reported_base_quota() => {
                self.account_resources
                    .quota_references
                    .get(&account.id)
                    .and_then(|reference| reference.exhaustion_wait_until(now, ttl))
                    .is_some()
            }
            _ => false,
        }
    }

    /// Structural eligibility. Mutable auth, quota, rate and circuits belong
    /// to RotationEngine, including their deadlines and recovery permits.
    pub(super) fn rotation_visible(
        &self,
        candidate: &RuntimeCandidate,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        self.rotation_configuration_block(candidate, model, allowed_protocols, scope)
            .is_none()
    }

    pub(super) fn rotation_configuration_block(
        &self,
        candidate: &RuntimeCandidate,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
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
        candidate.configuration_block(model, allowed_protocols, scope)
    }
}
