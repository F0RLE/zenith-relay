//! Bounded, process-local challenges. Hosted also requires the approved
//! operation ID. Neither a public attempt ID nor a reservation grants access.
use super::connectors::{
    AccountConnector, AuthCapabilities, AuthDecision, AuthPurpose, AuthState, AuthTarget,
};
use crate::{poison::mutex, unix_time_ms};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use std::{collections::HashMap, sync::Mutex, time::Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

const LIMIT: usize = 24;

/// Source and personal adapters keep the actual credential/revision fence in
/// their typed pending value. A reservation never grants account privileges.
#[derive(Clone, Copy)]
pub struct LoginScope {
    connector: &'static str,
    adapter: std::any::TypeId,
    category: AuthTarget,
    purpose: AuthPurpose,
}

impl LoginScope {
    pub fn source(connector: impl AccountConnector, reauthenticate: bool) -> Self {
        Self::new(connector, AuthTarget::Source, reauthenticate)
    }

    pub fn personal(connector: impl AccountConnector, reauthenticate: bool) -> Self {
        Self::new(connector, AuthTarget::Personal, reauthenticate)
    }

    pub fn openrouter(reauthenticate: bool) -> Self {
        Self::source(super::openrouter::OpenRouter, reauthenticate)
    }

    pub fn partner(provider: super::partner::Provider, reauthenticate: bool) -> Self {
        if provider.route().is_some() {
            Self::source(provider, reauthenticate)
        } else {
            Self::personal(provider, reauthenticate)
        }
    }

    fn new<C: AccountConnector>(connector: C, category: AuthTarget, reauthenticate: bool) -> Self {
        Self {
            connector: connector.connector_id(),
            adapter: std::any::TypeId::of::<C>(),
            category,
            purpose: if reauthenticate {
                AuthPurpose::Reauthenticate
            } else {
                AuthPurpose::Connect
            },
        }
    }

    fn allowed(self, id: &str, state: AuthState, expires_ms: u64) -> bool {
        let caps =
            AuthCapabilities::registered_adapter(self.connector, self.category, self.adapter);
        caps.decide(id, self.purpose, state, expires_ms, unix_time_ms()) == AuthDecision::Allowed
    }
}

fn expires_ms(deadline: Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(Instant::now());
    unix_time_ms().saturating_add(remaining.as_millis().try_into().unwrap_or(u64::MAX))
}

pub(super) fn nonce() -> String {
    let mut bytes = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(bytes.as_mut());
    URL_SAFE_NO_PAD.encode(*bytes)
}

pub struct Attempts<T>(Mutex<HashMap<String, Slot<T>>>);

impl<T> Default for Attempts<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct Slot<T> {
    scope: LoginScope,
    operation: Option<Uuid>,
    id: String,
    deadline: Instant,
    expires_ms: u64,
    state: State<T>,
}

impl<T> Slot<T> {
    fn active(&self, now: Instant) -> bool {
        let state = match self.state {
            State::Starting | State::Waiting(_) | State::Polling => AuthState::Pending,
            State::Cancelled => AuthState::Canceled,
            State::Committing => AuthState::Completed,
        };
        self.deadline > now && self.scope.allowed(&self.id, state, self.expires_ms)
    }
}

enum State<T> {
    Starting,
    Waiting(T),
    Polling,
    Cancelled,
    Committing,
}

/// A network future owns the slot until it publishes, returns to waiting,
/// or exits. A dropped future never leaves a redeemable code behind.
pub struct Reservation<'a, T> {
    owner: &'a Attempts<T>,
    key: String,
    active: bool,
}

impl<T> Drop for Reservation<'_, T> {
    fn drop(&mut self) {
        if self.active {
            mutex(&self.owner.0).remove(&self.key);
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum ClaimError {
    Expired,
    Busy,
}

impl<T> Attempts<T> {
    /// The device contract caps a challenge at one hour. Publishing always
    /// narrows this to the actual issuer deadline.
    pub fn start(&self, scope: LoginScope) -> Option<Reservation<'_, T>> {
        self.reserve(
            scope,
            None,
            Instant::now() + std::time::Duration::from_secs(3600),
        )
    }

    pub fn reserve(
        &self,
        scope: LoginScope,
        operation: Option<Uuid>,
        deadline: Instant,
    ) -> Option<Reservation<'_, T>> {
        let mut slots = mutex(&self.0);
        let now = Instant::now();
        slots.retain(|_, s| !matches!(s.state, State::Waiting(_)) || s.active(now));
        if deadline <= now
            || slots.len() >= LIMIT
            || operation.is_some() && slots.values().any(|s| s.operation == operation)
        {
            return None;
        }
        let key = nonce();
        let expires_ms = expires_ms(deadline);
        if !scope.allowed(&key, AuthState::Pending, expires_ms) {
            return None;
        }
        slots.insert(
            key.clone(),
            Slot {
                scope,
                operation,
                id: String::new(),
                deadline,
                expires_ms,
                state: State::Starting,
            },
        );
        Some(Reservation {
            owner: self,
            key,
            active: true,
        })
    }

    pub fn take(
        &self,
        operation: Option<Uuid>,
        id: &str,
    ) -> Result<(Reservation<'_, T>, T, Instant), ClaimError> {
        let mut slots = mutex(&self.0);
        let (key, slot) = slots
            .iter_mut()
            .find(|(_, s)| s.operation == operation && s.id == id && !id.is_empty())
            .ok_or(ClaimError::Expired)?;
        if !slot.active(Instant::now()) {
            return Err(ClaimError::Expired);
        }
        let value = match std::mem::replace(&mut slot.state, State::Polling) {
            State::Waiting(value) => value,
            State::Polling => return Err(ClaimError::Busy),
            other => {
                slot.state = other;
                return Err(ClaimError::Expired);
            }
        };
        Ok((
            Reservation {
                owner: self,
                key: key.clone(),
                active: true,
            },
            value,
            slot.deadline,
        ))
    }

    pub fn cancel(&self, operation: Option<Uuid>, id: &str) -> bool {
        let mut slots = mutex(&self.0);
        let Some((key, slot)) = slots
            .iter_mut()
            .find(|(_, s)| s.operation == operation && s.id == id && !id.is_empty())
        else {
            return false;
        };
        if !slot.active(Instant::now()) {
            return false;
        }
        match slot.state {
            State::Waiting(_) => {
                let key = key.clone();
                slots.remove(&key);
            }
            State::Polling => slot.state = State::Cancelled,
            _ => return false,
        }
        true
    }

    /// Used when switching or removing the selected personal identity.
    pub fn clear(&self) {
        mutex(&self.0).clear();
    }
}

impl<T> Reservation<'_, T> {
    pub fn publish(mut self, id: &str, value: T, deadline: Instant) -> bool {
        let mut slots = mutex(&self.owner.0);
        if !self.active || slots.values().any(|s| s.id == id) {
            return false;
        }
        let Some(slot) = slots.get_mut(&self.key) else {
            return false;
        };
        if !matches!(slot.state, State::Starting) {
            return false;
        }
        slot.deadline = slot.deadline.min(deadline);
        slot.expires_ms = slot.expires_ms.min(expires_ms(deadline));
        slot.id = id.to_owned();
        if !slot.active(Instant::now()) {
            return false;
        }
        slot.state = State::Waiting(value);
        self.active = false;
        true
    }

    pub fn current(&self) -> bool {
        self.active
            && mutex(&self.owner.0)
                .get(&self.key)
                .is_some_and(|s| s.active(Instant::now()) && matches!(s.state, State::Polling))
    }

    /// Serialize cancellation with requeue or the start of a durable write.
    /// The host still checks the credential, revision, proxy and owner.
    pub fn accept_reply(&mut self, pending: Option<T>) -> bool {
        let mut slots = mutex(&self.owner.0);
        let Some(slot) = slots.get_mut(&self.key) else {
            return false;
        };
        if !self.active || !slot.active(Instant::now()) || !matches!(slot.state, State::Polling) {
            return false;
        }
        slot.state = match pending {
            Some(value) => {
                self.active = false;
                State::Waiting(value)
            }
            None => State::Committing,
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reservations_do_not_cross_connector_categories_or_extend_utc_expiry() {
        let sessions = Attempts::<()>::default();
        let github = crate::providers::device::github::GitHub;
        assert!(sessions.start(LoginScope::source(github, false)).is_none());
        let scope = LoginScope::personal(github, true);
        let deadline = Instant::now() + Duration::from_secs(60);
        assert!(!sessions.start(scope).unwrap().publish("  ", (), deadline));
        let reservation = sessions.start(scope).unwrap();
        assert!(reservation.publish("one", (), deadline));
        mutex(&sessions.0).values_mut().next().unwrap().expires_ms = unix_time_ms();
        assert!(sessions.take(None, "one").is_err());
        assert!(!sessions.cancel(None, "one"));
    }

    #[test]
    fn independent_starts_cancellation_and_commit_have_one_owner() {
        let sessions = Attempts::default();
        let deadline = Instant::now() + Duration::from_secs(60);
        let op = Some(Uuid::from_u128(1));
        let scope = LoginScope::source(crate::providers::openrouter::OpenRouter, false);
        let first = sessions.reserve(scope, None, deadline).unwrap();
        let second = sessions.reserve(scope, None, deadline).unwrap();
        let hosted = sessions.reserve(scope, op, deadline).unwrap();
        assert!(sessions.reserve(scope, op, deadline).is_none());
        assert!(second.publish("second", 2, deadline));
        assert!(hosted.publish("hosted", 3, deadline));
        assert!(first.publish("first", 1, deadline));
        assert!(!sessions.cancel(None, "hosted"));
        assert!(sessions.take(op, "first").is_err());
        let (mut first, value, _) = sessions.take(None, "first").unwrap();
        assert_eq!(value, 1);
        assert_eq!(sessions.take(None, "first").err(), Some(ClaimError::Busy));
        assert!(sessions.cancel(None, "first"));
        assert!(!first.accept_reply(Some(1)));
        assert!(!first.accept_reply(None));
        let (mut second, value, _) = sessions.take(None, "second").unwrap();
        assert_eq!(value, 2);
        assert!(second.accept_reply(Some(4)));
        let (mut poll, value, _) = sessions.take(None, "second").unwrap();
        assert_eq!(value, 4);
        assert!(!second.accept_reply(Some(5)));
        assert!(poll.accept_reply(None));
        assert!(!sessions.cancel(None, "second"));
        let (mut request, _, _) = sessions.take(op, "hosted").unwrap();
        assert!(sessions.cancel(op, "hosted"));
        assert!(!request.current() && !request.accept_reply(None));
        assert!(sessions.reserve(scope, op, deadline).is_none());
        drop(request);
        assert!(sessions.reserve(scope, op, deadline).is_some());
    }

    #[test]
    fn bounds_apply_before_network_io_and_expiry_or_drop_releases_capacity() {
        let sessions = Attempts::default();
        let deadline = Instant::now() + Duration::from_secs(60);
        let scope = LoginScope::source(crate::providers::device::HuggingFace, true);
        let mut pending: Vec<_> = (0..LIMIT)
            .map(|_| sessions.reserve(scope, None, deadline).unwrap())
            .collect();
        assert!(sessions.reserve(scope, None, deadline).is_none());
        assert!(!pending.pop().unwrap().publish("old", 1, Instant::now()));
        assert!(
            sessions
                .reserve(scope, None, deadline)
                .unwrap()
                .publish("id", 2, deadline)
        );
        drop(sessions.take(None, "id").unwrap());
        assert!(sessions.take(None, "id").is_err());
        let previous = sessions.reserve(scope, None, deadline).unwrap();
        sessions.clear();
        assert!(!previous.publish("old", 1, deadline));
        assert!(sessions.reserve(scope, None, Instant::now()).is_none());
        assert!(mutex(&sessions.0).is_empty());
    }
}
