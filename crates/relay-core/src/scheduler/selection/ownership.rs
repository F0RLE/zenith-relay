//! Bounded response ownership and optional prompt-cache affinity.

use super::*;

impl PoolScheduler {
    pub(crate) fn observe_prompt_read(&mut self, key: &str, id: &str, observed: u64, units: u32) {
        if !self.is_retired() && self.candidates.contains_key(id) {
            self.prompt_affinity.record_read(key, id, observed, units);
        }
    }

    pub fn bind_response_affinity(
        &mut self,
        key: impl Into<String>,
        candidate_id: &str,
        now_ms: u64,
    ) -> bool {
        if !self.candidates.contains_key(candidate_id) {
            return false;
        }
        self.response_affinity.bind(key, candidate_id, now_ms);
        true
    }

    pub fn bind_prompt_affinity(
        &mut self,
        key: impl Into<String>,
        candidate_id: &str,
        now_ms: u64,
    ) -> bool {
        if self.is_retired()
            || !self
                .candidates
                .get(candidate_id)
                .is_some_and(|candidate| self.session_affinity_enabled(candidate))
        {
            return false;
        }
        self.prompt_affinity.bind(key, candidate_id, now_ms);
        true
    }

    /// Persist prompt affinity without allowing a temporary spillover
    /// candidate to become the new durable owner.  The existing owner is
    /// refreshed when the same candidate completes successfully. A successful
    /// material resource rebalance may replace it using the admission margins;
    /// temporary load and completion order alone never move the owner.
    pub fn bind_prompt_affinity_sticky(
        &mut self,
        key: impl Into<String>,
        candidate_id: &str,
        now_ms: u64,
    ) -> bool {
        if self.is_retired()
            || !self
                .candidates
                .get(candidate_id)
                .is_some_and(|candidate| self.session_affinity_enabled(candidate))
        {
            return false;
        }
        let key = key.into();
        let other_owner = self
            .prompt_affinity
            .get(&key, now_ms)
            .filter(|owner_id| *owner_id != candidate_id);
        if let Some(owner_id) = other_owner.filter(|_| self.rotation.mode().is_adaptive()) {
            let owner_id = owner_id.to_owned();
            // A quota refresh can arrive while the spillover request runs.
            self.sync_all_rotation_candidates();
            if self
                .rotation
                .has_material_resource_lead(candidate_id, &owner_id, now_ms)
            {
                self.prompt_affinity.bind(key, candidate_id, now_ms);
                return true;
            }
        }
        let bound = self
            .prompt_affinity
            .bind_if_unbound_or_same(&key, candidate_id, now_ms);
        if !bound {
            // Keep the durable owner, but remember successful spillovers so a
            // busy owner does not send every continuation to another cold member.
            self.remember_prompt_affinity_spillover(&key, candidate_id, now_ms);
        }
        bound
    }

    pub(crate) fn remember_prompt_affinity_spillover(
        &mut self,
        key: &str,
        candidate_id: &str,
        now_ms: u64,
    ) {
        if !self.is_retired() && self.candidates.contains_key(candidate_id) {
            self.prompt_affinity
                .remember_alternative(key, candidate_id, now_ms);
        }
    }

    pub fn restore_response_affinity(
        &mut self,
        key: impl Into<String>,
        candidate_id: &str,
        expires_at_ms: u64,
        now_ms: u64,
    ) -> bool {
        if !self.candidates.contains_key(candidate_id) || expires_at_ms <= now_ms {
            return false;
        }
        self.response_affinity
            .restore(key, candidate_id, expires_at_ms, now_ms);
        true
    }

    pub fn restore_prompt_affinity(
        &mut self,
        key: impl Into<String>,
        candidate_id: &str,
        expires_at_ms: u64,
        now_ms: u64,
    ) -> bool {
        let key = key.into();
        if self.is_retired()
            || !self.candidates.contains_key(candidate_id)
            || expires_at_ms <= now_ms
            || self.prompt_affinity.contains(&key, now_ms)
        {
            return false;
        }
        self.prompt_affinity
            .restore(key, candidate_id, expires_at_ms, now_ms);
        true
    }

    pub fn has_response_affinity(&mut self, key: &str, now_ms: u64) -> bool {
        self.response_affinity.contains(key, now_ms)
    }

    pub(crate) fn response_affinity_candidate(&mut self, key: &str, now_ms: u64) -> Option<String> {
        self.response_affinity.get(key, now_ms).map(str::to_string)
    }

    pub(crate) fn response_affinity_binding(
        &mut self,
        key: &str,
        now_ms: u64,
    ) -> Option<(String, u64)> {
        self.response_affinity
            .get_with_revision(key, now_ms)
            .map(|(candidate_id, revision)| (candidate_id.to_owned(), revision))
    }

    /// Returns whether the current affinity owner can structurally serve this
    /// route. Health, quota, capacity, and cooldown state are intentionally
    /// excluded: they are temporary and must not discard an opaque response
    /// continuation.
    pub(crate) fn response_affinity_owner_supports_route(
        &mut self,
        key: &str,
        model: &str,
        allowed_protocols: &[WireApi],
        request_scope: &CandidateScope,
        now_ms: u64,
    ) -> Option<bool> {
        let candidate_id = self.response_affinity.get(key, now_ms)?;
        self.candidates.get(candidate_id).map(|candidate| {
            // Pool membership and per-candidate policy are structural route
            // constraints. If the affinity owner left the key scope, the
            // opaque continuation cannot be sent there and the caller may
            // safely reset it before selecting another provider. Temporary
            // health, quota, capacity, and cooldown state remain excluded so
            // those conditions continue to wait for the original owner.
            candidate.is_configured(model, allowed_protocols, request_scope)
        })
    }

    /// An optional binding can be released for route exclusions or current
    /// ineligibility. A missing owner is not evidence of either.
    pub(crate) fn soft_response_affinity_is_unroutable(
        &mut self,
        key: &str,
        model: &str,
        allowed_protocols: &[WireApi],
        request_scope: &CandidateScope,
        excluded: &HashSet<String>,
        now_ms: u64,
    ) -> bool {
        let Some(candidate_id) = self.response_affinity.get(key, now_ms) else {
            return false;
        };
        if excluded.contains(candidate_id) {
            return true;
        }
        if !self.candidates.contains_key(candidate_id) {
            return false;
        }
        let candidate_id = candidate_id.to_owned();
        !self.is_eligible(
            &candidate_id,
            model,
            allowed_protocols,
            request_scope,
            now_ms,
        )
    }

    /// Returns whether the affinity owner still matches the model and wire
    /// contract, without considering the caller's mutable pool scope. This
    /// distinction lets the request layer reset a model switch immediately,
    /// while giving an owner that merely left the pool a chance to replay its
    /// bounded local continuation first.
    pub(crate) fn response_affinity_owner_supports_model(
        &mut self,
        key: &str,
        model: &str,
        allowed_protocols: &[WireApi],
        now_ms: u64,
    ) -> Option<bool> {
        let candidate_id = self.response_affinity.get(key, now_ms)?;
        self.candidates.get(candidate_id).map(|candidate| {
            candidate
                .model_configuration_block(model, allowed_protocols)
                .is_none()
        })
    }

    pub fn has_prompt_affinity(&mut self, key: &str, now_ms: u64) -> bool {
        self.prompt_affinity.contains(key, now_ms)
    }

    pub(crate) fn prompt_affinity_snapshot(&self, key: &str, now_ms: u64) -> Option<(String, u64)> {
        self.prompt_affinity
            .get_with_expiry(key, now_ms)
            .map(|(candidate_id, expires_at_ms)| (candidate_id.to_owned(), expires_at_ms))
    }

    pub(crate) fn prompt_affinity_binding(
        &mut self,
        key: &str,
        now_ms: u64,
    ) -> Option<(String, u64)> {
        self.prompt_affinity
            .get_with_revision(key, now_ms)
            .map(|(candidate_id, revision)| (candidate_id.to_owned(), revision))
    }

    pub fn invalidate_response_affinity(&mut self, key: &str) -> bool {
        self.response_affinity.invalidate(key)
    }

    pub fn invalidate_prompt_affinity(&mut self, key: &str) -> bool {
        !self.is_retired() && self.prompt_affinity.invalidate(key)
    }

    pub(crate) fn invalidate_prompt_affinity_for_candidate(
        &mut self,
        key: &str,
        candidate_id: &str,
    ) -> bool {
        !self.is_retired() && self.prompt_affinity.invalidate_if_owner(key, candidate_id)
    }

    /// Reuse ordinary cache-aware admission for the current physical owner.
    /// The caller must materialize saved history before clearing
    /// its binding; this predicate never moves the request or spends a trial.
    #[cfg(test)]
    pub(crate) fn automatic_response_owner_should_yield(
        &mut self,
        affinity_key: &str,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
        tried: &HashSet<String>,
        now_ms: u64,
    ) -> bool {
        let probe = SelectionRequest {
            model,
            allowed_protocols,
            scope,
            tried,
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms,
        };
        self.response_owner_should_yield(affinity_key, probe.into(), RotationOperation::Text)
    }

    pub(crate) fn response_owner_should_yield(
        &mut self,
        affinity_key: &str,
        mut query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> bool {
        if !self.rotation.mode().is_adaptive() {
            return false;
        }
        let now_ms = query.request.now_ms;
        let Some(owner_id) = self
            .response_affinity
            .get(affinity_key, now_ms)
            .map(str::to_owned)
        else {
            return false;
        };
        query.request.response_affinity_key = None;
        let Some(mut request) = self.prepare_rotation_request(&query, operation) else {
            return false;
        };
        self.retain_free_lanes(&mut request, drop);
        let Some(owner_member) = self.member_key_for(&owner_id) else {
            return false;
        };
        // The probe has no hard owner, so projection deduplicates protocol
        // aliases. Prefer the admitted route of the same physical member;
        // the saved opaque response binding itself must remain unchanged.
        let preferred = request.allowed_candidates.as_ref().and_then(|allowed| {
            allowed
                .iter()
                .find(|candidate_id| {
                    self.member_key_for(candidate_id).as_ref() == Some(&owner_member)
                })
                .cloned()
        });
        if request.preferred != preferred {
            request.cache_read_units = 0;
            request.preferred = preferred;
        }
        self.rotation
            .select(&request, now_ms)
            .is_some_and(|selected| {
                !selected.recovery
                    && self
                        .member_key_for(&selected.candidate_id)
                        .is_some_and(|member| member != owner_member)
            })
    }
}
