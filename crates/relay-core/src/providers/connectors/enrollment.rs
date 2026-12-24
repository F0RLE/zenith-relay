//! A login can be saved without proving that it adds independent pool capacity.
use super::GrantCapacity;
use std::collections::{HashMap, HashSet};

/// Derived from a validated credential, never from a public account descriptor.
pub struct GrantClaim {
    pub(in crate::providers) capacity: GrantCapacity,
    /// A verified owner may also overlap an older issuer-wide credential.
    exclusive_issuer: Option<GrantCapacity>,
    verified: bool,
}

/// Check a final pool, including all sources from the same batch.
#[derive(Default)]
pub struct PoolClaims {
    owners: HashSet<GrantCapacity>,
    excluded: HashSet<GrantCapacity>,
}

impl PoolClaims {
    pub fn admit(&mut self, claim: GrantClaim) -> bool {
        if self.excluded.contains(&claim.capacity)
            || claim
                .exclusive_issuer
                .as_ref()
                .is_some_and(|id| self.owners.contains(id))
            || !self.owners.insert(claim.capacity)
        {
            return false;
        }
        self.excluded.extend(claim.exclusive_issuer);
        true
    }
}

impl GrantClaim {
    pub(in crate::providers) fn principal(
        capacity: GrantCapacity,
        exclusive_issuer: Option<GrantCapacity>,
    ) -> Self {
        Self {
            capacity,
            exclusive_issuer,
            verified: true,
        }
    }

    pub(in crate::providers) fn shared(issuer: GrantCapacity) -> Self {
        Self {
            capacity: issuer,
            exclusive_issuer: None,
            verified: false,
        }
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn capacity(&self) -> &GrantCapacity {
        &self.capacity
    }

    pub fn exclusive_issuer(&self) -> Option<&GrantCapacity> {
        self.exclusive_issuer.as_ref()
    }

    /// Only a confirmed match can identify an existing connection. The issuing
    /// client, audience and target revision must still pass the adapter checks.
    pub fn same_owner(&self, other: &Self) -> bool {
        self.verified && other.verified && self.capacity == other.capacity
    }

    pub fn conflicts_in_pool(&self, other: &Self) -> bool {
        self.capacity == other.capacity
            || self.exclusive_issuer.as_ref() == Some(&other.capacity)
            || other.exclusive_issuer.as_ref() == Some(&self.capacity)
    }
}

/// Host-owned revision fences, captured before authorization. Do not search
/// the live inventory for a replacement target after an exchange completes.
pub struct LoginCandidates<T>(HashMap<GrantCapacity, Option<T>>);

impl<T> Default for LoginCandidates<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> LoginCandidates<T> {
    pub fn remember(&mut self, claim: GrantClaim, target: T) {
        if claim.verified {
            self.0
                .entry(claim.capacity)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(target));
        }
    }

    pub fn resolve(&self, claim: &GrantClaim) -> Result<Option<&T>, &'static str> {
        if !claim.verified {
            return Ok(None);
        }
        match self.0.get(&claim.capacity) {
            None => Ok(None),
            Some(Some(target)) => Ok(Some(target)),
            Some(None) => Err("multiple saved connections match this login"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_logins_and_independent_pool_members_are_different_decisions() {
        let issuer = || GrantCapacity::derive("provider", &[]);
        let owner =
            |id| GrantClaim::principal(GrantCapacity::derive("provider", &[id]), Some(issuer()));
        let shared = GrantClaim::shared(issuer());
        let a = owner("a");
        let b = owner("b");
        assert!(!shared.same_owner(&shared) && shared.conflicts_in_pool(&shared));
        assert!(a.conflicts_in_pool(&shared) && shared.conflicts_in_pool(&a));
        assert!(a.same_owner(&owner("a")) && a.conflicts_in_pool(&owner("a")));
        assert!(!a.same_owner(&b) && !a.conflicts_in_pool(&b));
        let mut candidates = LoginCandidates::default();
        candidates.remember(GrantClaim::shared(issuer()), 1);
        candidates.remember(owner("a"), 2);
        assert_eq!(candidates.resolve(&shared), Ok(None));
        assert_eq!(candidates.resolve(&a), Ok(Some(&2)));
        assert_eq!(candidates.resolve(&b), Ok(None));
        candidates.remember(owner("a"), 3);
        assert!(candidates.resolve(&a).is_err());
        let mut pool = PoolClaims::default();
        assert!(pool.admit(a));
        assert!(pool.admit(b));
        assert!(!pool.admit(owner("a")));
        assert!(!pool.admit(shared));
        let mut pool = PoolClaims::default();
        assert!(pool.admit(GrantClaim::shared(issuer())));
        assert!(!pool.admit(owner("b")));
    }
}
