use super::{Fingerprint, HeaderMap, Mutex, Reply, StatusCode, UNAVAILABLE};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const MAX_CALLS: usize = 256;
const CALL_TTL: Duration = Duration::from_secs(3600);
const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;

pub(super) type Calls = HashMap<Fingerprint, Call>;

pub(super) struct Call {
    owner: Fingerprint,
    // Only client-created calls need a session binding in place of the local offer.
    session: Option<Fingerprint>,
    accepted: Option<Instant>,
}

fn prune(calls: &mut Calls) {
    calls.retain(|_, call| call.accepted.is_none_or(|at| at.elapsed() < CALL_TTL));
}

pub(super) fn record_offer(calls: &Mutex<Calls>, id: &str, owner: Fingerprint) -> Reply<()> {
    let mut calls = calls.lock().map_err(|_| UNAVAILABLE)?;
    prune(&mut calls);
    let key = Sha256::digest(id).into();
    if calls.len() >= MAX_CALLS || calls.contains_key(&key) {
        return Err(UNAVAILABLE);
    }
    calls.insert(
        key,
        Call {
            owner,
            session: None,
            accepted: Some(Instant::now()),
        },
    );
    Ok(())
}

// Codex Desktop v3 posts the offer itself. These headers identify its wire
// format, not ownership: only a successful authenticated upstream upgrade
// under the still-current profile can accept a new binding.
fn desktop_session(path: &str, headers: &HeaderMap) -> Option<Fingerprint> {
    if !path.starts_with("/live/rtc_") || path.contains('?') {
        return None;
    }
    let single = |name: &'static str| {
        let mut values = headers.get_all(name).iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    if single("openai-alpha")? != "quicksilver=v2" {
        return None;
    }
    let mut hash = Sha256::new();
    for name in ["x-session-id", "session-id", "thread-id"] {
        let value = single(name)?;
        let id = uuid::Uuid::try_parse(value).ok()?;
        if value.len() != 36 || id.is_nil() {
            return None;
        }
        hash.update(id.as_bytes());
    }
    Some(hash.finalize().into())
}

pub(super) struct Pending<'a> {
    calls: &'a Mutex<Calls>,
    key: Fingerprint,
}

impl Pending<'_> {
    pub(super) fn accept(self) -> Reply<()> {
        let mut calls = self.calls.lock().map_err(|_| UNAVAILABLE)?;
        let call = calls.get_mut(&self.key).ok_or(FORBIDDEN)?;
        call.accepted = Some(Instant::now());
        Ok(())
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        // Includes cancellation, timeout and a profile change during upgrade.
        if let Ok(mut calls) = self.calls.lock()
            && calls
                .get(&self.key)
                .is_some_and(|call| call.accepted.is_none())
        {
            calls.remove(&self.key);
        }
    }
}

pub(super) fn begin_join<'a>(
    calls: &'a Mutex<Calls>,
    id: &str,
    owner: Fingerprint,
    path: &str,
    headers: &HeaderMap,
) -> Reply<Option<Pending<'a>>> {
    let key = Sha256::digest(id).into();
    let mut table = calls.lock().map_err(|_| UNAVAILABLE)?;
    prune(&mut table);
    let session = desktop_session(path, headers);
    if let Some(call) = table.get(&key) {
        if call.owner != owner
            || call.accepted.is_none()
            || (call.session.is_some() && call.session != session)
        {
            return Err(FORBIDDEN);
        }
        return Ok(None);
    }
    let session = session.ok_or(FORBIDDEN)?;
    if table.len() >= MAX_CALLS {
        return Err(UNAVAILABLE);
    }
    table.insert(
        key,
        Call {
            owner,
            session: Some(session),
            accepted: None,
        },
    );
    Ok(Some(Pending { calls, key }))
}
