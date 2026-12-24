//! Fairness applies to independent decisions. A preview, opaque continuation,
//! or retained warm session cannot consume another session's turn.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct WeightRound {
    total: i64,
    limit: i64,
}

impl WeightRound {
    pub(super) fn new(group: &[ReadyCandidate]) -> Self {
        let total = group
            .iter()
            .fold(0_i64, |sum, m| sum.saturating_add(i64::from(m.weight)));
        Self {
            total,
            limit: total.saturating_mul(32),
        }
    }

    fn bound(self, credit: i128) -> i64 {
        let limit = i128::from(self.limit);
        credit.clamp(-limit, limit) as i64
    }
}

impl RoundRobinCursor {
    fn latest(&self) -> Option<(&str, i32)> {
        if let Some((&id, (key, priority))) = self.pending.last_key_value()
            && id > self.committed
        {
            return Some((key, *priority));
        }
        (self.committed != 0).then_some((&self.capacity_key, self.priority))
    }

    fn last_for(&self, key: &str) -> Option<u64> {
        let pending = self
            .pending
            .iter()
            .rev()
            .find_map(|(&id, (member, _))| (member == key).then_some(id));
        self.last_turn.get(key).copied().max(pending)
    }
}

impl RotationEngine {
    #[cfg(test)]
    pub(in crate::scheduler::rotation::engine) fn credits(&self) -> impl Iterator<Item = &Credit> {
        self.rotation_credit
            .values()
            .flat_map(|ledger| ledger.values())
    }

    pub(super) fn rotation_score(
        credits: Option<&HashMap<String, Credit>>,
        m: &ReadyCandidate,
        round: WeightRound,
    ) -> i64 {
        let balance = credits
            .and_then(|ledger| ledger.get(&m.keys.capacity_key))
            .map_or(0, |credit| credit.balance);
        round.bound(balance).saturating_add(i64::from(m.weight))
    }

    pub(super) fn choose_turn<'a>(
        &self,
        request: &RotationRequest,
        group: &'a [ReadyCandidate],
    ) -> Option<&'a ReadyCandidate> {
        if self.mode == RotationMode::RoundRobin {
            let cursor = self.round_robin_cursor.get(&request.route_key);
            let position = cursor.and_then(|cursor| {
                let (latest, priority) = cursor.latest()?;
                let key = if group.iter().any(|m| m.keys.capacity_key == latest) {
                    latest
                } else {
                    request
                        .allowed_candidates
                        .iter()
                        .flat_map(|ids| ids.iter())
                        .filter_map(|id| self.candidate(id))
                        .filter(|m| {
                            m.supports_route(&request.route_key, &request.model, request.operation)
                                .is_ok()
                        })
                        .filter_map(|m| {
                            Some((cursor.last_for(&m.capacity_key)?, m.capacity_key.as_str()))
                        })
                        .max()
                        .map_or(latest, |(_, key)| key)
                };
                let priority = self
                    .physical
                    .get(key)
                    .and_then(|group| group.ids.first())
                    .map_or(priority, |id| self.candidates[id].candidate.priority);
                Some((Reverse(priority), key))
            });
            return group.iter().min_by_key(|m| {
                let key = (Reverse(m.priority), m.keys.capacity_key.as_str());
                (position.is_some_and(|pos| key <= pos), key)
            });
        }
        if group.len() <= 1 {
            return group.first();
        }
        let round = WeightRound::new(group);
        let credits = self.rotation_credit.get(&request.route_key);
        group
            .iter()
            .max_by_key(|m| self.turn_key(credits, m, round))
    }

    fn turn_key<'a>(
        &self,
        credits: Option<&HashMap<String, Credit>>,
        m: &'a ReadyCandidate,
        round: WeightRound,
    ) -> (i64, i32, Reverse<&'a str>) {
        let tie = match self.mode {
            RotationMode::WeightedRoundRobin => m.priority,
            // Equally urgent resets can saturate both shares. Break only the
            // tie, never spend another member's next turn.
            RotationMode::Automatic if m.resources.share() > 1 => {
                m.resources.expiry_share.saturating_sub(1) as i32
            }
            _ => 0,
        };
        (
            Self::rotation_score(credits, m, round),
            tie,
            Reverse(&m.keys.id),
        )
    }

    /// Sort weakest first for `pop`. A smaller group tightens the credit
    /// clamp. For any pair the difference of their clamped balances varies
    /// monotonically with the bound, so both endpoints must agree.
    pub(super) fn order_fixed_turns(&self, route: &str, group: &mut [ReadyCandidate]) -> bool {
        let round = WeightRound::new(group);
        if round.limit > i64::MAX - i64::from(u32::MAX) {
            return false;
        }
        let credits = self.rotation_credit.get(route);
        group.sort_unstable_by(|a, b| {
            self.turn_key(credits, a, round)
                .cmp(&self.turn_key(credits, b, round))
        });
        if credits.is_none() || group.len() <= 2 {
            return true;
        }
        // These two remain in every contested suffix of that order.
        let smallest = WeightRound::new(&group[..2]);
        group.is_sorted_by(|a, b| {
            self.turn_key(credits, a, smallest) <= self.turn_key(credits, b, smallest)
        })
    }

    // Peers see outstanding reservations, but a failed pre-dispatch fence
    // removes only its own contribution, never a snapshot of older balances.
    pub(in crate::scheduler::rotation::engine) fn reserve_turn(
        &mut self,
        route: &str,
        group: Vec<ReadyCandidate>,
        selected: &str,
    ) -> Option<ReservedTurn> {
        if self.mode == RotationMode::RoundRobin {
            let member = group.into_iter().find(|m| m.keys.id == selected)?;
            let cursor = self.round_robin_cursor.entry(route.to_owned()).or_default();
            cursor.pending.insert(
                self.next_lease_id,
                (member.keys.capacity_key.clone(), member.priority),
            );
            return Some(ReservedTurn::Ordered);
        }
        if group.len() < 2 {
            return None;
        }
        let round = WeightRound::new(&group);
        let mut deltas = Vec::with_capacity(group.len());
        let ledger = self.rotation_credit.entry(route.to_owned()).or_default();
        for member in group {
            let credit = if let Some(existing) = ledger.get_mut(&member.keys.capacity_key) {
                existing
            } else {
                ledger
                    .entry(member.keys.capacity_key.clone())
                    .or_insert(Credit {
                        since: self.next_lease_id,
                        ..Default::default()
                    })
            };
            let debit = if member.keys.id == selected {
                round.total
            } else {
                0
            };
            let delta = i64::from(member.weight) - debit;
            credit.balance += i128::from(delta);
            credit.pending += 1;
            deltas.push((member.keys, delta));
        }
        Some(ReservedTurn::Weighted {
            deltas,
            limit: round.limit,
        })
    }

    pub(in crate::scheduler::rotation::engine) fn finish_turn(
        &mut self,
        route: &str,
        id: LeaseId,
        turn: ReservedTurn,
        commit: bool,
    ) {
        match turn {
            ReservedTurn::Ordered => {
                let Some(cursor) = self.round_robin_cursor.get_mut(route) else {
                    return;
                };
                let Some((key, priority)) = cursor.pending.remove(&id.0) else {
                    return;
                };
                if commit {
                    let last = cursor.last_turn.entry(key.clone()).or_default();
                    *last = (*last).max(id.0);
                    if cursor.committed < id.0 {
                        cursor.committed = id.0;
                        cursor.capacity_key = key;
                        cursor.priority = priority;
                    }
                }
            }
            ReservedTurn::Weighted { deltas, limit } => {
                let Some(ledger) = self.rotation_credit.get_mut(route) else {
                    return;
                };
                for (keys, delta) in deltas {
                    let Some(credit) = ledger
                        .get_mut(&keys.capacity_key)
                        .filter(|credit| credit.since <= id.0)
                    else {
                        continue;
                    };
                    credit.pending -= 1;
                    if commit {
                        credit.latest_claim = credit.latest_claim.max(Some((id.0, limit)));
                    } else {
                        credit.balance -= i128::from(delta);
                    }
                    // Clipping one side of a partially confirmed wave loses the
                    // offsetting turns. Selection still bounds every live score.
                    if credit.pending == 0
                        && let Some((_, bound)) = credit.latest_claim.take()
                    {
                        let bound = i128::from(bound);
                        credit.balance = credit.balance.clamp(-bound, bound);
                    }
                }
            }
        }
    }
}
