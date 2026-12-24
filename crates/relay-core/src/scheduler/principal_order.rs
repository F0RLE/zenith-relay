use std::{borrow::Borrow, collections::VecDeque};

/// One turn per principal, independent of the number of waiting requests.
#[derive(Clone)]
pub struct PrincipalOrder<P>(VecDeque<P>);

impl<P> Default for PrincipalOrder<P> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<P: PartialEq> PrincipalOrder<P> {
    pub fn register(&mut self, principal: P) {
        if !self.0.contains(&principal) {
            self.0.push_back(principal);
        }
    }

    pub fn remove(&mut self, principal: &P) {
        self.0.retain(|item| item != principal);
    }

    pub fn served<Q: PartialEq + ?Sized>(&mut self, principal: &Q)
    where
        P: Borrow<Q>,
    {
        if let Some(index) = self.0.iter().position(|item| item.borrow() == principal)
            && let Some(item) = self.0.remove(index)
        {
            self.0.push_back(item);
        }
    }

    /// The caller returns the oldest ready request for each principal.
    pub fn next<T>(&self, ready: impl FnMut(&P) -> Option<T>) -> Option<T> {
        self.0.iter().find_map(ready)
    }
}
