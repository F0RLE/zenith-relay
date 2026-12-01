//! Share debug state and fence queued work to the session that requested it.

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
struct DebugState(AtomicU64);

impl DebugState {
    fn set(&self, enabled: bool) {
        // The low bit enables diagnostics; every update invalidates queued work.
        let _ = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |epoch| {
                Some((epoch & !1).wrapping_add(2) | u64::from(enabled))
            });
    }

    fn epoch(&self) -> Option<u64> {
        let epoch = self.0.load(Ordering::Acquire);
        (epoch & 1 == 1).then_some(epoch)
    }
}

static DEBUG: DebugState = DebugState(AtomicU64::new(0));

/// Only detailed diagnostics use the debug flag, not errors or crash reports.
pub(crate) fn is_debug_enabled() -> bool {
    DEBUG.epoch().is_some()
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct DebugSession(u64);

impl DebugSession {
    pub(crate) fn capture() -> Option<Self> {
        DEBUG.epoch().map(Self)
    }

    pub(crate) fn is_current(self) -> bool {
        Self::capture() == Some(self)
    }

    pub(super) fn epoch(self) -> u64 {
        self.0
    }
}

pub(super) fn set_debug_enabled(enabled: bool) {
    DEBUG.set(enabled);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_state_is_opt_in_and_invalidates_queued_epochs() {
        let debug = DebugState::default();
        assert_eq!(debug.epoch(), None);
        debug.set(true);
        let first = debug.epoch().unwrap();
        debug.set(false);
        assert_eq!(debug.epoch(), None);
        debug.set(true);
        assert_ne!(debug.epoch().unwrap(), first);
    }
}
