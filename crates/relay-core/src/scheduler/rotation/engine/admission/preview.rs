//! One card preview owns a fixed, deduplicated admission snapshot per route.
//! Removing a winner doesn't change route eligibility or consume a lease.

use super::*;

pub(in crate::scheduler) struct RoutePreview {
    request: RotationRequest,
    now: u64,
    ready: Vec<ReadyCandidate>,
    ordered: Vec<String>,
}

impl RotationEngine {
    pub(in crate::scheduler) fn preview_route(
        &self,
        mut request: RotationRequest,
        now: u64,
    ) -> RoutePreview {
        debug_assert!(request.owner.is_none() && request.preferred.is_none());
        debug_assert!(request.warm_fallbacks.is_empty());
        let ready = self.ready_candidates(&request, now);
        // Only ordered rotation consults the original allowlist after the
        // physical candidates have passed admission.
        if self.mode != RotationMode::RoundRobin {
            request.allowed_candidates = None;
        }
        RoutePreview {
            ready,
            request,
            now,
            ordered: Vec::new(),
        }
    }
}

impl RoutePreview {
    pub(in crate::scheduler) fn next(&mut self, engine: &RotationEngine) -> Option<String> {
        if let Some(id) = self.ordered.pop() {
            return Some(id);
        }
        if self.ready.is_empty() {
            return None;
        }
        // A minimum-load group stays ahead of busier members until it empties.
        // Any other cut can change after just one removal (e.g. a quota lead).
        let mut stable = matches!(
            engine.mode,
            RotationMode::Automatic | RotationMode::WeightedRoundRobin
        ) && !self.ready.iter().any(|m| m.recovery);
        let mut previous = self.ready.len();
        let plan = engine.plan(
            self.ready.clone(),
            &self.request,
            self.now,
            None,
            |stage, group| {
                stable &= stage == Stage::ParallelLoad || previous == group.len();
                previous = group.len();
            },
        );
        let selected = plan.selected?;
        let mut group = plan.group;
        if stable
            && group.len() > 1
            && (engine.mode == RotationMode::WeightedRoundRobin || fixed_pacing(&group))
            && engine.order_fixed_turns(&self.request.route_key, &mut group)
        {
            debug_assert_eq!(group.last().map(|m| &m.keys.id), Some(&selected.keys.id));
            if group.len() == self.ready.len() {
                self.ready = Vec::new();
            } else {
                let batch = group
                    .iter()
                    .map(|m| m.keys.id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                self.ready.retain(|m| !batch.contains(m.keys.id.as_str()));
            }
            self.ordered = group
                .into_iter()
                .map(|member| member.keys.id.clone())
                .collect();
            return self.ordered.pop();
        }
        // The request builder retains one binding per physical member. Ordered
        // round robin also consults this allowlist when its cursor disappears.
        if let Some(ids) = &mut self.request.allowed_candidates {
            ids.remove(&selected.keys.id);
        }
        self.ready
            .retain(|m| m.keys.capacity_key != selected.keys.capacity_key);
        Some(selected.keys.id.clone())
    }
}

fn fixed_pacing(group: &[ReadyCandidate]) -> bool {
    // Unequal retained work can change compensation when the peak leaves.
    // If the last paced member leaves, the quota comparison can change too.
    let first = &group[0];
    group.iter().all(|m| m.affinity_work == first.affinity_work)
        && (!group.iter().any(|m| m.resources.paced())
            || group
                .iter()
                .all(|m| m.resources.unmeasured() || m.resources.paced()))
}
