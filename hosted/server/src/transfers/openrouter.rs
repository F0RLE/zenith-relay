//! Headless sign-in stays inside the vault process. The control API sees only
//! the usual owner approval for the fixed, non-secret intake instruction.
use super::*;
use std::time::Instant;
use zenith_relay_core::providers::openrouter::{Challenge, Pending};

pub(super) struct SignIn {
    client: reqwest::Client,
    challenges: Attempts<Pending>,
}

fn start(sessions: &Attempts<Pending>, id: Uuid, deadline: Instant) -> Option<Challenge> {
    let start = sessions.reserve(LoginScope::openrouter(false), Some(id), deadline)?;
    let (pending, mut challenge) = Pending::begin();
    let expires = pending.deadline().min(deadline);
    challenge.expires_in_seconds = expires.saturating_duration_since(Instant::now()).as_secs();
    (challenge.expires_in_seconds > 0 && start.publish(&challenge.attempt_id, pending, expires))
        .then_some(challenge)
}

fn parse_reply(reply: &[u8]) -> Option<(&str, &str)> {
    let (attempt, code) = std::str::from_utf8(reply).ok()?.split_once('\n')?;
    (attempt.len() == 43
        && attempt
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && (1..=2048).contains(&code.len())
        && code.bytes().all(|b| b.is_ascii_graphic()))
    .then_some((attempt, code))
}

impl SignIn {
    #[cfg(test)]
    pub(super) fn fixture(client: reqwest::Client) -> Self {
        Self {
            client,
            challenges: Attempts::default(),
        }
    }

    pub(super) fn new(ip: std::net::Ipv4Addr) -> Result<Self, &'static str> {
        Ok(Self {
            client: crate::outbound::openrouter_auth_client(ip)?,
            challenges: Attempts::default(),
        })
    }

    pub(super) async fn begin(&self, w: &Worker, id: Uuid, upload: &WebUpload) -> Response {
        let now = Instant::now();
        let ttl = match w
            .vault
            .openrouter_permit(&w.origin, id, upload, false)
            .await
        {
            Ok(ttl) => ttl,
            Err(Error::Conflict | Error::Stale) => return intake_denied(),
            Err(_) => return unavailable(),
        };
        let Some(deadline) = now.checked_add(Duration::from_secs(ttl)) else {
            return intake_denied();
        };
        match start(&self.challenges, id, deadline) {
            Some(prompt) => http::success(json!({
                "state": "pending", "operation_id": id, "authorization": prompt
            })),
            None => unavailable(),
        }
    }

    pub(super) async fn finish(
        &self,
        w: &Worker,
        id: Uuid,
        upload: &WebUpload,
        reply: &[u8],
    ) -> Result<Option<Uuid>, Error> {
        let (attempt, code) = parse_reply(reply).ok_or(Error::Invalid)?;
        w.vault
            .openrouter_permit(&w.origin, id, upload, false)
            .await?;
        let (mut claim, pending, _) = self
            .challenges
            .take(Some(id), attempt)
            .map_err(|_| Error::Stale)?;
        // Recheck the session and consume the operation before sending. No
        // database lock spans provider I/O, including on a slow connection.
        w.vault
            .openrouter_permit(&w.origin, id, upload, true)
            .await?;
        let issued = pending
            .exchange_with_client(code, &self.client)
            .await
            .map_err(|_| Error::Invalid)?;
        if !claim.accept_reply(None) {
            return Err(Error::Stale);
        }
        w.vault
            .commit_openrouter(&w.origin, id, upload, &issued)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_is_pinned_one_time_and_scoped_to_the_approval() {
        assert!(SignIn::new(std::net::Ipv4Addr::LOCALHOST).is_err());
        let pending = Attempts::default();
        let id = Uuid::new_v4();
        let deadline = Instant::now() + Duration::from_secs(90);
        let challenge = start(&pending, id, deadline).unwrap();
        assert!((1..=90).contains(&challenge.expires_in_seconds));
        assert!(
            pending
                .take(Some(Uuid::new_v4()), &challenge.attempt_id)
                .is_err()
        );
        assert!(start(&pending, id, deadline).is_none());
        assert!(pending.take(Some(id), &challenge.attempt_id).is_ok());
        assert!(pending.take(Some(id), &challenge.attempt_id).is_err());
        assert!(start(&pending, id, Instant::now()).is_none());
        let body = format!("{}\nsynthetic", challenge.attempt_id);
        assert!(parse_reply(body.as_bytes()).is_some());
        assert!(parse_reply(format!("{body}\nproxy").as_bytes()).is_none());
        assert!(parse_reply(b"invalid\n").is_none());
    }
}
