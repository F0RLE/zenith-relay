//! Member observations, configuration updates and draining removal.

use super::*;

impl PoolScheduler {
    /// Return whether membership or resource changes should wake waiting requests.
    pub(crate) fn set_account_scheduling_resources(
        &mut self,
        mut resources: AccountSchedulingResources,
    ) -> bool {
        let live_account = |id: &str| {
            self.candidates
                .get(id)
                .is_some_and(|candidate| candidate.kind == CandidateKind::OAuthAccount)
                && !self.retired_candidates.contains(id)
        };
        resources.capacity_cards.retain(|id, _| live_account(id));
        resources.spend_deadlines.retain(|id, _| live_account(id));
        resources
            .quota_limits
            .retain(|id, limits| live_account(id) && !limits.is_unlimited());
        resources
            .quota_references
            .retain(|id, reference| id != &reference.source_account_id && live_account(id));
        resources.linked_quota_limit_readers.retain(|id, readers| {
            readers.retain(|reader| id != &reader.source_account_id);
            live_account(id) && !readers.is_empty()
        });

        let current = &mut self.account_resources;
        let guards_changed = current.configured_accounts != resources.configured_accounts
            || current.unavailable_accounts != resources.unavailable_accounts;
        current.configured_accounts = resources.configured_accounts;
        current.unavailable_accounts = resources.unavailable_accounts;
        let cards_changed = self
            .candidates
            .replace_projection(&mut current.capacity_cards, resources.capacity_cards);
        let deadline_changed = self
            .candidates
            .replace_projection(&mut current.spend_deadlines, resources.spend_deadlines);
        let references_changed = self
            .candidates
            .replace_projection(&mut current.quota_references, resources.quota_references);
        let evidence_changed = self.candidates.replace_projection(
            &mut current.linked_quota_limit_readers,
            resources.linked_quota_limit_readers,
        );
        let limits_changed = self
            .candidates
            .replace_projection(&mut current.quota_limits, resources.quota_limits);
        guards_changed
            || cards_changed
            || deadline_changed
            || references_changed
            || evidence_changed
            || limits_changed
    }

    pub(crate) fn set_account_quota_limits(
        &mut self,
        account_id: &str,
        limits: AccountQuotaLimits,
    ) -> bool {
        if self.account_candidate_for_update(account_id).is_none() {
            return false;
        }
        let saved = &mut self.account_resources.quota_limits;
        let previous = if limits.is_unlimited() {
            saved.remove(account_id)
        } else {
            saved.insert(account_id.to_owned(), limits)
        };
        if previous.unwrap_or_default() == limits {
            return false;
        }
        self.candidates.mark_for_rotation(account_id);
        true
    }

    pub fn invalidate_quota_reference_source(&mut self, account_id: &str) -> bool {
        let references = &mut self.account_resources.quota_references;
        let previous = references.len();
        references.retain(|id, reference| {
            if reference.source_account_id != account_id {
                return true;
            }
            self.candidates.mark_for_rotation(id);
            false
        });
        let mut evidence_changed = false;
        self.account_resources
            .linked_quota_limit_readers
            .retain(|id, readers| {
                let previous = readers.len();
                readers.retain(|reader| reader.source_account_id != account_id);
                if readers.len() != previous {
                    self.candidates.mark_for_rotation(id);
                    evidence_changed = true;
                }
                !readers.is_empty()
            });
        references.len() != previous || evidence_changed
    }

    pub fn set_quota_stale_after_ms(&mut self, stale_after_ms: u64) {
        self.quota_stale_after_ms = stale_after_ms.max(1);
        self.rotation
            .set_quota_stale_after_ms(self.quota_stale_after_ms);
    }

    pub(crate) fn update_provider_quota(
        &mut self,
        id: &str,
        connector: crate::providers::keys::KeyConnector,
        mut quota: crate::quota::ProviderQuota,
    ) -> bool {
        let Some(candidate) = self.candidates.get_mut(id) else {
            return false;
        };
        if !connector.subscription()
            || candidate.key_access.map(|access| access.connector) != Some(connector)
            || quota.observed_at_ms <= candidate.provider_quota.observed_at_ms
            || quota.windows.is_empty()
            || !quota.valid()
            || !quota.retain_blocks(
                &candidate.provider_quota,
                connector.plan_counter(),
                self.quota_stale_after_ms,
            )
        {
            return false;
        }
        candidate.provider_quota = quota;
        true
    }

    pub(crate) fn reject_provider_quota_checkpoint(
        &mut self,
        id: &str,
        connector: crate::providers::keys::KeyConnector,
        mut quota: crate::quota::ProviderQuota,
    ) -> bool {
        let revoked = self.invalidate_provider_quota(id, connector, quota.observed_at_ms);
        quota.keep_blocks_only();
        self.update_provider_quota(id, connector, quota) || revoked
    }

    pub(crate) fn invalidate_provider_quota(
        &mut self,
        id: &str,
        connector: crate::providers::keys::KeyConnector,
        read_started_ms: u64,
    ) -> bool {
        let changed = self.candidates.get_mut(id).is_some_and(|candidate| {
            connector.subscription()
                && candidate.key_access.map(|access| access.connector) == Some(connector)
                && candidate.provider_quota.observed_at_ms <= read_started_ms
                && candidate.provider_quota.keep_blocks_only()
        });
        if changed {
            self.rotation.invalidate_provider_quota(id, read_started_ms);
        }
        changed
    }

    pub fn upsert(&mut self, candidate: RuntimeCandidate) {
        let candidate_id = candidate.id.clone();
        if self.candidates.get(&candidate_id).is_some_and(|previous| {
            previous.kind != candidate.kind
                || previous.key_access != candidate.key_access
                || previous.source_id != candidate.source_id
                || previous.account_id != candidate.account_id
        }) {
            self.remove(&candidate_id);
        }
        let new_registration = if self.retired_candidates.remove(&candidate_id) {
            self.clear_registration_gates(&candidate_id);
            true
        } else {
            !self.candidates.contains_key(&candidate_id)
        };
        let previous = self.candidates.get(&candidate_id);
        if new_registration
            || previous.is_some_and(|old| {
                old.enabled != candidate.enabled
                    || old.draining != candidate.draining
                    || old.secret_available != candidate.secret_available
                    || old.protocol != candidate.protocol
                    || old.model_protocols != candidate.model_protocols
                    || old.native_images != candidate.native_images
                    || old.model_rules != candidate.model_rules
                    || !old.models.is_subset(&candidate.models)
            })
        {
            self.forget_shared_rate_limits(&candidate_id);
            self.bump_candidate_permission_revision(&candidate_id);
        }
        if new_registration {
            self.response_affinity.invalidate_candidate(&candidate_id);
            self.prompt_affinity.invalidate_candidate(&candidate_id);
        }
        self.candidates.insert(candidate, new_registration);
    }

    pub(crate) fn bump_candidate_permission_revision(&mut self, candidate_id: &str) {
        let revision = self
            .next_candidate_permission_revision
            .checked_add(1)
            .expect("candidate permission revision exhausted");
        self.next_candidate_permission_revision = revision;
        self.candidate_permission_revisions
            .insert(candidate_id.to_owned(), revision);
    }

    pub fn remove(&mut self, candidate_id: &str) -> Option<RuntimeCandidate> {
        self.account_resources.capacity_cards.remove(candidate_id);
        self.account_resources
            .configured_accounts
            .remove(candidate_id);
        self.account_resources
            .unavailable_accounts
            .remove(candidate_id);
        self.account_resources.spend_deadlines.remove(candidate_id);
        self.account_resources.quota_limits.remove(candidate_id);
        self.forget_shared_rate_limits(candidate_id);
        self.invalidate_quota_reference_source(candidate_id);
        self.account_resources.quota_references.remove(candidate_id);
        self.account_resources
            .linked_quota_limit_readers
            .remove(candidate_id);
        let existing = self.candidates.get(candidate_id).cloned()?;
        self.candidate_permission_revisions.remove(candidate_id);
        // The rotation engine retains old leases itself. Retire its identity now,
        // not after drain, so a same-id re-add cannot inherit a late outcome.
        self.rotation.remove(candidate_id);
        if self.active_request_count(candidate_id) > 0 {
            // Do not tear down activity or executor ownership underneath an
            // in-flight request. The candidate is immediately ineligible for
            // new work and is finalized once its last lease is released.
            // Keep response affinity until the request layer can consume a
            // bounded native replay for a continuation arriving after this
            // candidate is removed. The retired candidate remains ineligible
            // for new routing.
            self.prompt_affinity.invalidate_candidate(candidate_id);
            if let Some(candidate) = self.candidates.get_mut(candidate_id) {
                candidate.enabled = false;
                candidate.draining = true;
            }
            self.retired_candidates.insert(candidate_id.to_string());
            return Some(existing);
        }
        self.remove_now(candidate_id)
    }

    pub(super) fn remove_now(&mut self, candidate_id: &str) -> Option<RuntimeCandidate> {
        self.rotation.remove(candidate_id);
        self.retired_candidates.remove(candidate_id);
        // Retain the short-lived response owner so a pending continuation can
        // load its bounded native replay and hand off to another candidate.
        self.prompt_affinity.invalidate_candidate(candidate_id);
        self.reservations.remove_idle_candidate(candidate_id);
        self.clear_registration_gates(candidate_id);
        self.candidates.remove(candidate_id)
    }

    fn clear_registration_gates(&mut self, candidate_id: &str) {
        self.execution_fences.remove(candidate_id);
        self.capability_blocks
            .retain(|(blocked_candidate, _)| blocked_candidate != candidate_id);
    }

    pub(super) fn finalize_retired_if_idle(&mut self, candidate_id: &str) {
        if self.retired_candidates.contains(candidate_id)
            && self.active_request_count(candidate_id) == 0
        {
            let _ = self.remove_now(candidate_id);
        }
    }

    pub fn candidate(&self, candidate_id: &str) -> Option<&RuntimeCandidate> {
        self.candidates.get(candidate_id)
    }

    /// Removed records can still own active work, but settings and discovery
    /// must not register them again while that work drains.
    pub(crate) fn candidate_for_update(&self, candidate_id: &str) -> Option<&RuntimeCandidate> {
        if self.retired || self.retired_candidates.contains(candidate_id) {
            return None;
        }
        self.candidate(candidate_id)
    }

    pub(crate) fn account_candidate_for_update(
        &self,
        account_id: &str,
    ) -> Option<&RuntimeCandidate> {
        self.candidate_for_update(account_id).filter(|candidate| {
            candidate.kind == CandidateKind::OAuthAccount
                && candidate.account_id.as_deref() == Some(account_id)
        })
    }

    pub(crate) fn candidate_permission_revision(&self, candidate_id: &str) -> u64 {
        self.candidate_permission_revisions
            .get(candidate_id)
            .copied()
            .unwrap_or_default()
    }

    pub fn candidates(&self) -> impl Iterator<Item = &RuntimeCandidate> {
        self.candidates.values()
    }

    pub fn update_candidate_availability(
        &mut self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota: CandidateQuota,
    ) -> bool {
        self.update_candidate_availability_at(candidate_id, enabled, health, quota, None)
    }

    pub fn update_candidate_availability_at(
        &mut self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota: CandidateQuota,
        quota_updated_at_ms: Option<u64>,
    ) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        let quota_changed = candidate.quota != quota;
        let quota_timestamp_changed =
            quota_updated_at_ms.is_some() && candidate.quota_updated_at_ms != quota_updated_at_ms;
        candidate.enabled = enabled;
        candidate.health = health;
        candidate.quota = quota;
        if quota_changed || quota_timestamp_changed {
            candidate.quota_updated_at_ms = quota_updated_at_ms;
        }
        true
    }

    /// Updates the operational and quota state from one fresh account snapshot
    /// while holding the scheduler lock. Keeping these fields together avoids
    /// dispatching with a newly refreshed quota and stale provider credits.
    pub fn update_candidate_availability_with_quota_at(
        &mut self,
        candidate_id: &str,
        enabled: bool,
        health: CandidateHealth,
        quota_state: CandidateQuotaState,
    ) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        candidate.enabled = enabled;
        candidate.health = health;
        candidate.set_quota_state(quota_state);
        true
    }

    pub fn update_candidate_quota_at(
        &mut self,
        candidate_id: &str,
        quota_state: CandidateQuotaState,
    ) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        candidate.set_quota_state(quota_state);
        true
    }

    pub fn set_execution_fence(&mut self, candidate_id: &str, fenced: bool) -> bool {
        if fenced {
            return self.begin_execution_fence(candidate_id).is_some();
        }
        if !self.candidates.contains_key(candidate_id) {
            return false;
        }
        if let Some((epoch, _)) = self.execution_fences.get(candidate_id).copied() {
            self.end_execution_fence(candidate_id, epoch);
        }
        true
    }

    pub(crate) fn begin_execution_fence(&mut self, candidate_id: &str) -> Option<u64> {
        self.candidates.get(candidate_id)?;
        if let Some((epoch, count)) = self.execution_fences.get_mut(candidate_id) {
            *count = count
                .checked_add(1)
                .expect("execution fence count exhausted");
            return Some(*epoch);
        }
        self.next_execution_fence_epoch = self
            .next_execution_fence_epoch
            .checked_add(1)
            .expect("execution fence epoch exhausted");
        let epoch = self.next_execution_fence_epoch;
        self.execution_fences
            .insert(candidate_id.to_string(), (epoch, 1));
        Some(epoch)
    }

    pub(crate) fn revoke_fenced_dispatch(&mut self, candidate_id: &str, epoch: u64) {
        if self
            .execution_fences
            .get(candidate_id)
            .is_some_and(|f| f.0 == epoch)
            && self.candidate_for_update(candidate_id).is_some()
        {
            self.bump_candidate_permission_revision(candidate_id);
        }
    }

    pub(crate) fn end_execution_fence(&mut self, candidate_id: &str, epoch: u64) {
        let Some((current_epoch, count)) = self.execution_fences.get_mut(candidate_id) else {
            return;
        };
        if *current_epoch != epoch {
            // A removed and re-added candidate owns a different fence group.
            return;
        }
        if *count <= 1 {
            self.execution_fences.remove(candidate_id);
        } else {
            *count -= 1;
        }
    }

    pub fn block_capability(&mut self, candidate_id: &str, model: &str) -> bool {
        self.candidates.contains_key(candidate_id)
            && self
                .capability_blocks
                .insert((candidate_id.to_string(), crate::model_id_key(model)))
    }

    pub fn clear_capability_blocks(&mut self, candidate_id: &str) -> bool {
        let previous_block_count = self.capability_blocks.len();
        self.capability_blocks
            .retain(|(blocked_candidate, _)| blocked_candidate != candidate_id);
        self.capability_blocks.len() != previous_block_count
    }

    pub fn set_candidate_health(&mut self, candidate_id: &str, health: CandidateHealth) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        candidate.health = health;
        true
    }

    /// Pause an account after its bound proxy failed. Existing non-eligible
    /// provider states (reauth, checkpoint, block) stay authoritative.
    pub fn pause_for_proxy_failure(&mut self, candidate_id: &str) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        if candidate.health.is_eligible() {
            candidate.health = CandidateHealth::ProxyPaused;
            return true;
        }
        false
    }

    /// Clear only a proxy pause; other account health states are not revived.
    pub fn resume_from_proxy_pause(&mut self, candidate_id: &str) -> bool {
        let Some(candidate) = self.candidates.get_mut(candidate_id) else {
            return false;
        };
        if candidate.health == CandidateHealth::ProxyPaused {
            candidate.health = CandidateHealth::Healthy;
            return true;
        }
        false
    }
}
