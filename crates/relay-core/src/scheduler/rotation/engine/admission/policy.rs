//! Ordered decisions, not a composite score: money, failures, cold quota
//! reserve, latency, load, headroom and shares. Each cut is monotonic.

use super::*;

struct Contest<'a, F> {
    members: &'a mut Vec<ReadyCandidate>,
    request: &'a RotationRequest,
    cache_priority: bool,
    observer: &'a mut F,
    locality: &'a mut LocalityDecision,
    reason: Reason,
}

impl RotationRequest {
    fn warm(&self, member: &ReadyCandidate) -> bool {
        self.preferred.as_ref() == Some(&member.keys.id)
            || self.warm_fallbacks.contains(&member.keys.id)
    }

    fn measured_spare(&self, member: &ReadyCandidate) -> bool {
        self.preferred.as_ref() != Some(&member.keys.id)
            && self.measured_fallbacks.contains(&member.keys.id)
            && self.warm_fallbacks.contains(&member.keys.id)
    }
}

impl<F: FnMut(Stage, &[ReadyCandidate])> Contest<'_, F> {
    fn keep(
        &mut self,
        stage: Stage,
        reason: Reason,
        mut predicate: impl FnMut(&ReadyCandidate) -> bool,
    ) -> u8 {
        let before = self.members.len();
        let preferred = self.request.preferred.as_deref();
        let mut removed_warm = 0u8;
        self.members.retain(|member| {
            let keep = predicate(member);
            if !keep && Some(member.keys.id.as_str()) == preferred {
                self.locality.rejected = Some(match reason {
                    Reason::LeastLoaded => CacheAffinityReason::ParallelLoad,
                    Reason::QuotaHeadroom => CacheAffinityReason::QuotaHeadroom,
                    Reason::ProviderCredits => CacheAffinityReason::ProviderCredits,
                    Reason::Stability => CacheAffinityReason::Health,
                    Reason::Recovery => CacheAffinityReason::RecoveryProbe,
                    _ => CacheAffinityReason::RoutingPolicy,
                });
            } else if !keep
                && self.locality.warm_ranking.is_some()
                && self.request.warm_fallbacks.contains(&member.keys.id)
            {
                removed_warm = removed_warm.saturating_add(1);
            }
            keep
        });
        if before != self.members.len() {
            self.reason = reason;
        }
        if let Some(stats) = &mut self.locality.warm_ranking {
            match stage {
                Stage::ParallelLoad => stats.removed_by_load = removed_warm,
                Stage::ResourceHeadroom => stats.removed_by_resources = removed_warm,
                _ => {}
            }
        }
        (self.observer)(stage, self.members);
        removed_warm
    }

    fn keep_healthy(
        &mut self,
        filter: CacheAffinityHealthFilter,
        predicate: impl FnMut(&ReadyCandidate) -> bool,
    ) {
        let removed = self.keep(Stage::Health, Reason::Stability, predicate);
        if let Some(stats) = &mut self.locality.warm_ranking {
            match filter {
                CacheAffinityHealthFilter::FailureScore => stats.removed_by_failure = removed,
                CacheAffinityHealthFilter::FirstOutputLatency => stats.removed_by_latency = removed,
            }
        }
        // Each cut only removes members. A later cut on the remaining group
        // cannot explain an earlier exclusion of the preferred member.
        if self.locality.rejected == Some(CacheAffinityReason::Health) {
            self.locality.health_filter.get_or_insert(filter);
        }
    }

    fn failures(&mut self) {
        let request = self.request;
        if self.cache_priority && !request.warm_fallbacks.is_empty() {
            let measured = self
                .members
                .iter()
                .filter(|m| request.measured_spare(m))
                .count();
            self.locality.warm_ranking = Some(WarmRanking {
                measured: measured.try_into().unwrap_or(u8::MAX),
                latency_overrides: Some(0),
                ..Default::default()
            });
        }
        if let Some(best) = self.members.iter().map(|m| m.failure_score_milli).min() {
            self.keep_healthy(CacheAffinityHealthFilter::FailureScore, |m| {
                m.failure_score_milli.saturating_sub(best) < HEALTH_FAILURE_SWITCH_MARGIN_MILLI
            });
        }
    }

    fn defer_cold_last_percent(&mut self) {
        // Only a still-admitted peer with fresh headroom justifies deferral.
        // Recompute on retries: a busy or already-tried peer cannot strand a chat.
        let request = self.request;
        let defer = |m: &ReadyCandidate| {
            m.resources
                .remaining
                .is_some_and(|v| v <= COLD_QUOTA_RESERVE_BASIS_POINTS)
                && !request.warm(m)
        };
        if self.members.iter().any(defer)
            && self.members.iter().any(|m| {
                m.resources
                    .remaining
                    .is_some_and(|v| v > COLD_QUOTA_RESERVE_BASIS_POINTS)
            })
        {
            self.keep(Stage::ColdQuotaReserve, Reason::QuotaHeadroom, |m| {
                !defer(m)
            });
        }
    }

    fn latency(&mut self) {
        let cache_priority = self.cache_priority;
        let request = self.request;
        if let Some(best) = self
            .members
            .iter()
            .filter_map(|m| m.first_output_latency_ms)
            .min()
        {
            let threshold =
                u128::from(best.max(1)) * u128::from(1_000 + HEALTH_LATENCY_SWITCH_MARGIN_MILLI);
            // Latency history compares different turns. Never trade a measured
            // prefix for that estimate alone. Load and resources still apply.
            let mut latency_override = None;
            let mut spare_overrides = 0u8;
            self.keep_healthy(CacheAffinityHealthFilter::FirstOutputLatency, |m| {
                let Some(ms) = m.first_output_latency_ms else {
                    return true;
                };
                if u128::from(ms.max(1)) * 1_000 < threshold {
                    return true;
                }
                if cache_priority
                    && request.preferred.as_ref() == Some(&m.keys.id)
                    && request.cache_read_units > 0
                {
                    latency_override = Some(CacheLatencyOverride {
                        read_units: request.cache_read_units,
                        best_ms: best,
                        preferred_ms: ms,
                    });
                    return true;
                }
                if cache_priority && request.measured_spare(m) {
                    spare_overrides = spare_overrides.saturating_add(1);
                    return true;
                }
                false
            });
            self.locality.latency_override = latency_override;
            if let Some(stats) = &mut self.locality.warm_ranking {
                stats.latency_overrides = Some(spare_overrides);
            }
        }
    }

    fn load(&mut self) {
        // Let idle members earn their normal shares. Under load compare the
        // work *after* assigning the request, including only this owner's
        // measured input saving. The base unit is a normal rotation turn.
        if self.members.iter().all(|m| m.active_work == 0) {
            return;
        }
        let request = self.request;
        let projected = |m: &ReadyCandidate| {
            u64::from(m.active_work) + u64::from(request.work_units(&m.keys.id) - 1)
        };
        let Some(best) = self.members.iter().min_by(|a, b| {
            (projected(a) * u64::from(b.effective_capacity))
                .cmp(&(projected(b) * u64::from(a.effective_capacity)))
        }) else {
            return;
        };
        let (load, capacity) = (projected(best), u64::from(best.effective_capacity));
        let preferred = self.request.preferred.as_deref();
        let warm_allowance = self.request.warm_allowance();
        self.keep(Stage::ParallelLoad, Reason::LeastLoaded, |m| {
            let allowance = if preferred == Some(m.keys.id.as_str()) {
                warm_allowance
            } else {
                0
            };
            projected(m).saturating_sub(u64::from(allowance)) * capacity
                <= load * u64::from(m.effective_capacity)
        });
    }

    fn headroom(&mut self, engine: &RotationEngine, now: u64) {
        let quota = self
            .members
            .iter()
            .filter_map(|m| m.resources.remaining)
            .filter(|v| *v > 0)
            .max();
        let credits = self
            .members
            .iter()
            .filter_map(|m| m.resources.credits)
            .max();
        self.locality.quota = quota;
        self.locality.credits = credits;
        let request = self.request;
        let protected = request.preferred.as_ref().and_then(|owner| {
            if let Some(member) = self.members.iter().find(|m| m.keys.id == *owner) {
                return Some((owner, member.resources));
            }
            if request.operation != RotationOperation::Text
                || !matches!(
                    engine.candidate_availability(request, owner, now),
                    CandidateAvailability::Blocked(CandidateBlockReason::QuotaExhausted)
                        | CandidateAvailability::WaitUntil {
                            reason: CandidateBlockReason::RateLimited
                                | CandidateBlockReason::QuotaExhausted
                                | CandidateBlockReason::LinkedQuotaExhausted,
                            ..
                        }
                )
            {
                return None;
            }
            request
                .ranked_fallbacks(self.cache_priority)
                .find_map(|id| {
                    let spare = self.members.iter().find(|m| {
                        m.keys.id == *id && (m.resources.unmeasured() || engine.linked_quota(id))
                    })?;
                    Some((id, spare.resources))
                })
        });
        if let Some(best) = quota {
            let strongest = resources::Resources {
                remaining: Some(best),
                ..Default::default()
            };
            let move_owner =
                protected.is_some_and(|(id, prior)| engine.resource_lead(strongest, prior, id));
            let paced = engine.mode == RotationMode::Automatic
                && self.members.iter().any(|m| m.resources.paced());
            let explicit = engine.mode == RotationMode::SubscriptionExpiry
                && self.members.iter().any(|m| m.resources.expiry.is_some());
            self.keep(Stage::ResourceHeadroom, Reason::QuotaHeadroom, |m| {
                if let Some((id, prior)) = protected {
                    if move_owner {
                        if !engine.resource_lead(m.resources, prior, id) {
                            return false;
                        }
                    } else if id == &m.keys.id {
                        return true;
                    }
                }
                let Some(value) = m.resources.remaining.filter(|v| *v > 0) else {
                    return engine.mode == RotationMode::Automatic && m.resources.unmeasured();
                };
                if !explicit
                    && value <= CACHE_AFFINITY_QUOTA_LOW_WATER_BASIS_POINTS
                    && m.resources.share() == 1
                    && best.saturating_sub(value) >= MATERIAL_QUOTA_LEAD_BASIS_POINTS
                {
                    return false;
                }
                if request.warm_fallbacks.contains(&m.keys.id) {
                    return best.saturating_sub(value) < QUOTA_SWITCH_MARGIN_BASIS_POINTS;
                }
                explicit || paced || best.saturating_sub(value) < QUOTA_SWITCH_MARGIN_BASIS_POINTS
            });
        } else if let Some(best) = credits {
            let preferred = self.request.preferred.as_deref();
            self.keep(Stage::ResourceHeadroom, Reason::ProviderCredits, |m| {
                if engine.mode == RotationMode::Automatic && m.resources.unmeasured() {
                    return true;
                }
                m.resources.credits.is_some_and(|v| {
                    v == best
                        || (preferred == Some(m.keys.id.as_str())
                            && best.saturating_sub(v) < PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS)
                })
            });
        }
    }

    fn pace(&mut self, mode: RotationMode) {
        if self.members.iter().any(|m| self.request.warm(m)) {
            return;
        }
        if mode == RotationMode::SubscriptionExpiry
            && let Some(first) = self.members.iter().filter_map(|m| m.resources.expiry).min()
        {
            self.keep(Stage::SubscriptionExpiry, Reason::SubscriptionExpiry, |m| {
                m.resources.expiry == Some(first)
            });
            return;
        }
        if mode != RotationMode::Automatic {
            return;
        }
        let window = self
            .members
            .iter()
            .any(|m| m.resources.window_share.is_some());
        let expiry = self.members.iter().any(|m| m.resources.expiry_share > 1);
        // Retained turns do not spend independent rotation credits. Instead
        // give less occupied peers a bounded boost only on new text work.
        let peak = if self.request.operation == RotationOperation::Text {
            self.members
                .iter()
                .map(|m| m.affinity_work)
                .max()
                .unwrap_or_default()
        } else {
            0
        };
        let bonus = |member: &ReadyCandidate| {
            let gap = peak.saturating_sub(member.affinity_work);
            (gap / member.affinity_work.max(8)).min(2)
        };
        let compensate = self.members.iter().any(|m| bonus(m) > 0);
        if !window && !expiry && !compensate {
            return;
        }
        for member in &mut *self.members {
            member.weight = member
                .weight
                .saturating_mul(member.resources.share())
                .saturating_mul(1 + bonus(member));
        }
        if compensate {
            self.reason = Reason::ResourcePace;
        } else if self
            .members
            .iter()
            .any(|m| m.resources.share() != self.members[0].resources.share())
        {
            self.reason = if window {
                Reason::ResourcePace
            } else {
                Reason::SubscriptionExpiry
            };
        }
        (self.observer)(Stage::ResourcePace, self.members);
    }
}

impl RotationEngine {
    pub(super) fn apply_policy(
        &self,
        members: &mut Vec<ReadyCandidate>,
        request: &RotationRequest,
        now: u64,
        prices: Option<&Prices>,
        locality: &mut LocalityDecision,
        observer: &mut impl FnMut(Stage, &[ReadyCandidate]),
    ) -> Reason {
        let mut contest = Contest {
            members,
            request,
            cache_priority: request.cache_priority(self.mode, prices),
            observer,
            locality,
            reason: Reason::WeightedRotation,
        };
        if request.owner.is_some() || contest.members.is_empty() {
            return Reason::HardOwner;
        }
        if self.mode == RotationMode::Failover {
            let first = contest
                .members
                .iter()
                .min_by_key(|m| (Reverse(m.priority), &m.keys.id))
                .unwrap()
                .keys
                .clone();
            contest.keep(Stage::ManualOrder, Reason::ManualPriority, |m| {
                m.keys.id == first.id
            });
            return Reason::ManualPriority;
        }
        if let Some(prices) = prices
            && self.mode == RotationMode::Automatic
            && let Some(lowest) = contest.members.iter().map(|m| prices[&m.keys.id]).min()
        {
            // Neither soft feedback nor a recovery trial authorizes a premium.
            contest.keep(Stage::PurchaseCost, Reason::PurchaseCost, |m| {
                prices[&m.keys.id] == lowest
            });
        }
        // A due 1011 probe is permission, not priority over healthy traffic.
        // A scoped wake or the last eligible route can still take the permit.
        if self.mode == RotationMode::Automatic && contest.members.iter().any(|m| !m.recovery) {
            let internal_close = |m: &ReadyCandidate| {
                m.recovery && self.internal_close_probe(&m.keys.id, &request.route_key, now)
            };
            if contest.members.iter().any(internal_close) {
                contest.keep(Stage::Recovery, Reason::Stability, |m| !internal_close(m));
            }
        }
        if let Some(due) = contest
            .members
            .iter()
            .filter(|m| m.recovery)
            .min_by_key(|m| (m.due_at_ms, &m.keys.id))
            .map(|m| m.keys.clone())
        {
            if self.mode.is_adaptive()
                && contest
                    .members
                    .iter()
                    .any(|m| !m.recovery && request.warm(m))
            {
                contest.keep(Stage::Recovery, Reason::WeightedRotation, |m| !m.recovery);
            } else {
                contest.keep(Stage::Recovery, Reason::Recovery, |m| m.keys.id == due.id);
                return Reason::Recovery;
            }
        }
        if self.mode == RotationMode::RoundRobin {
            return Reason::ManualPriority;
        }
        if self.mode == RotationMode::WeightedRoundRobin {
            return Reason::WeightedRotation;
        }
        contest.failures();
        if self.mode == RotationMode::Automatic
            && prices.is_none()
            && request.operation == RotationOperation::Text
        {
            contest.defer_cold_last_percent();
        }
        contest.latency();
        let strict_date = self.mode == RotationMode::SubscriptionExpiry
            && !contest.members.iter().any(|m| request.warm(m));
        if !strict_date {
            contest.load();
        }
        if prices.is_none() || self.mode == RotationMode::SubscriptionExpiry {
            contest.headroom(self, now);
            contest.pace(self.mode);
        }
        if strict_date {
            contest.load();
        }
        contest.reason
    }
}
