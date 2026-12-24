//! Coalesce local attempts and early wakeups. Each waiter keeps its own timer, live SQL
//! checks and locked claim. A hint contains neither a route nor a permit.
use super::{HashMap, Instant, MAX_HINTS, State, Uuid};

#[derive(Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::inference) enum Resource {
    Source(Uuid),
    Api(Uuid, u32),
    Account(Uuid, u32),
}

impl Resource {
    fn slots(&self) -> usize {
        match self {
            Self::Source(_) => 1,
            Self::Account(_, slots) | Self::Api(_, slots) => (*slots as usize).max(1),
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
pub(super) struct Supply(Vec<Resource>);

impl Supply {
    pub(super) fn new(routes: impl ExactSizeIterator<Item = Resource>) -> Option<Self> {
        // Never retain a large roster just to coalesce signals.
        if routes.len() == 0 || routes.len() >= MAX_HINTS {
            return None;
        }
        let mut resources: Vec<_> = routes.collect();
        resources.sort_unstable();
        resources.dedup();
        Some(Self(resources))
    }

    pub(super) fn contains(&self, resource: &Resource) -> bool {
        self.0.binary_search(resource).is_ok()
    }

    pub(super) fn contested(
        routes: impl ExactSizeIterator<Item = Resource>,
    ) -> Option<(Self, usize)> {
        let ready = Self::new(routes)?;
        // SQL counts earlier waiters separately on each shared source. If
        // every route has at most N slots, the (N+1)th identical contender
        // cannot win until one earlier claim finishes. Include a sole ready
        // source: the first SQL quote does not yet check queue precedence.
        let parallel = ready.0.iter().map(Resource::slots).max()?;
        Some((ready, parallel))
    }

    fn width(&self) -> usize {
        self.0
            .iter()
            .map(Resource::slots)
            .fold(0, usize::saturating_add)
    }
}

impl State {
    pub(super) fn release_leaders(&self, now: Instant) -> Vec<usize> {
        self.leaders(now, false)
    }

    pub(super) fn leaders(&self, now: Instant, single: bool) -> Vec<usize> {
        // First per workspace in database order. Only identical physical
        // sets can share a wakeup budget: even a partial overlap may have
        // independent capacity. Unknown supply keeps the per-workspace rule.
        let mut groups = HashMap::<_, HashMap<Uuid, usize>>::new();
        for (index, entry) in self.waiters.iter().enumerate() {
            if now < entry.until {
                groups
                    .entry(entry.blocked_on.as_ref())
                    .or_default()
                    .entry(entry.space)
                    .or_insert(index);
            }
        }
        let mut leaders = Vec::new();
        for (supply, mut heads) in groups {
            let limit = supply.map_or(heads.len(), Supply::width);
            // One local close frees one slot. Skip already signalled heads
            // within the physical width, so two closes can advance two
            // workspaces. A peer notification may cover multiple releases.
            let one = single
                && supply.is_some()
                && heads.values().all(|&i| self.waiters[i].rank_us.is_some());
            if !one && heads.len() <= limit {
                leaders.extend(heads.into_values());
            } else if heads.values().any(|&i| self.waiters[i].rank_us.is_some()) {
                let mut ranked = heads.into_values().collect::<Vec<_>>();
                ranked.sort_unstable_by_key(|&i| self.waiters[i].rank());
                let mut eligible = ranked.into_iter().take(limit);
                if one {
                    leaders.extend(eligible.find(|&i| self.waiters[i].retry_at.is_some()));
                } else {
                    leaders.extend(eligible);
                }
            } else {
                for _ in 0..limit {
                    if let Some(index) = self.order.next(|space| heads.remove(space)) {
                        leaders.push(index);
                    }
                }
            }
        }
        leaders
    }
}
