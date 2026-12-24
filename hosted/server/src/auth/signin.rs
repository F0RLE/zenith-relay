use super::*;
use sqlx::types::Json;
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::Instant,
};
use tokio::sync::Semaphore;
use webauthn_rs::prelude::{
    DiscoverableAuthentication, DiscoverableKey, Passkey, PublicKeyCredential, Uuid,
};

const LIFE: Duration = Duration::from_secs(120);
const CAP: usize = 64;
const MAX_PREPARING: usize = 2;

pub(super) struct Attempts {
    book: Mutex<Book>,
    preparing: Semaphore,
}

impl Default for Attempts {
    fn default() -> Self {
        Self {
            book: Mutex::default(),
            preparing: Semaphore::new(MAX_PREPARING),
        }
    }
}

#[derive(Default)]
struct Book {
    pending: HashMap<[u8; 32], Pending>,
    starts: VecDeque<Instant>,
}

struct Pending {
    phase: Phase,
    until: Instant,
}

enum Phase {
    Passkey(DiscoverableAuthentication, Epochs),
    Totp(SecondFactor),
}

#[derive(Clone, Copy, sqlx::FromRow)]
pub(super) struct Epochs {
    pub(super) installation_epoch: i64,
    pub(super) user_epoch: i64,
    pub(super) login_revision: i64,
    pub(super) deadline_ms: i64,
}

pub(super) enum Source {
    Passkey(Vec<u8>),
    Identity(Uuid),
}

struct SecondFactor {
    owner: Uuid,
    source: Source,
    epochs: Epochs,
    factor: Uuid,
    deadline_ms: i64,
    checks: totp::CodeChecks,
}

impl Attempts {
    pub(super) fn cancel(&self, headers: &HeaderMap) {
        if let Some(token) = browser::cookie(headers, ATTEMPT) {
            self.book.lock().unwrap().take(&token);
        }
    }
}

impl Book {
    fn budget(&mut self, now: Instant) -> bool {
        self.pending.retain(|_, p| p.until > now);
        while self.starts.front().is_some_and(|t| *t + LIFE <= now) {
            self.starts.pop_front();
        }
        if self.starts.len() >= CAP || self.pending.len() >= CAP {
            return false;
        }
        self.starts.push_back(now);
        true
    }

    fn take(&mut self, token: &Token) -> Option<Pending> {
        self.pending
            .remove(&**token)
            .filter(|p| p.until > Instant::now())
    }

    fn insert(&mut self, token: &Token, pending: Pending) -> bool {
        let now = Instant::now();
        self.pending.retain(|_, p| p.until > now);
        if self.pending.len() >= CAP || pending.until <= now {
            return false;
        }
        self.pending.insert(**token, pending);
        true
    }
}

fn busy() -> Response {
    http::error(
        StatusCode::TOO_MANY_REQUESTS,
        "admin_rate_limited",
        "Too many sign-in attempts.",
    )
}

fn sign_in_admin<'a>(s: &'a App, headers: &HeaderMap) -> http::ResponseResult<&'a Admin> {
    if !browser::same_origin(headers, &s.origin) {
        return Err(forbidden().into());
    }
    s.auth.as_ref().ok_or_else(|| unavailable().into())
}

fn take_attempt<'a>(
    s: &'a App,
    headers: &HeaderMap,
    unusable: fn() -> Response,
) -> http::ResponseResult<(&'a Admin, Token, Pending)> {
    let admin = sign_in_admin(s, headers)?;
    let token = browser::cookie(headers, ATTEMPT).ok_or_else(unusable)?;
    let pending = admin.attempts.book.lock().unwrap().take(&token);
    Ok((admin, token, pending.ok_or_else(unusable)?))
}

pub(super) async fn options(State(s): State<App>, headers: HeaderMap) -> Response {
    let admin = match sign_in_admin(&s, &headers) {
        Ok(admin) => admin,
        Err(error) => return error.into_response(),
    };
    let Ok(_preparing) = admin.attempts.preparing.try_acquire() else {
        return http::retry_soon(busy());
    };
    let now = Instant::now();
    if !admin.attempts.book.lock().unwrap().budget(now) {
        return busy();
    }
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let epochs = sqlx::query_as::<_, Epochs>("SELECT * FROM relay_hosted.owner_login_context($1)")
        .bind(&s.origin)
        .fetch_one(&s.pool)
        .await;
    let (Ok(epochs), Some(token), Ok((mut opts, proof))) = (
        epochs,
        browser::random(),
        admin.webauthn.start_discoverable_authentication(),
    ) else {
        return unavailable();
    };
    // Explicit button gesture rather than conditional autocomplete.
    opts.mediation = None;
    opts.public_key.timeout = Some(LIFE.as_millis() as u32);
    let mut book = admin.attempts.book.lock().unwrap();
    if let Some(old) = browser::cookie(&headers, ATTEMPT) {
        book.pending.remove(&*old);
    }
    if !book.insert(
        &token,
        Pending {
            phase: Phase::Passkey(proof, epochs),
            until: now + LIFE,
        },
    ) {
        return busy();
    }
    let mut r = http::success(opts);
    browser::set(&mut r, ATTEMPT, Some(&token), LIFE.as_secs() as u32);
    admin.federation.cancel(&headers, &mut r);
    r
}

pub(super) async fn verify(State(s): State<App>, req: Request) -> Response {
    let (admin, _, pending) = match take_attempt(&s, req.headers(), denied) {
        Ok(attempt) => attempt,
        Err(error) => return error.into_response(),
    };
    let Pending {
        phase: Phase::Passkey(authentication, epochs),
        until,
    } = pending
    else {
        return denied();
    };
    let previous = browser::cookie(req.headers(), SESSION);
    let device = SessionDevice::read(req.headers());
    let Some(credential) = crate::setup::credential::<PublicKeyCredential>(req).await else {
        return denied();
    };
    if credential.type_ != "public-key" {
        return denied();
    }
    let Ok((user, id)) = admin
        .webauthn
        .identify_discoverable_authentication(&credential)
    else {
        return denied();
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let read = sqlx::query_as::<_, (i64, Json<Passkey>)>(
        "SELECT revision, passkey FROM relay_hosted.owner_verifier($1,$2,$3,$4,$5)",
    )
    .bind(&s.origin)
    .bind(user)
    .bind(id)
    .bind(epochs.installation_epoch)
    .bind(epochs.user_epoch)
    .fetch_optional(&s.pool)
    .await;
    let (revision, key) = match read {
        Ok(Some((rev, Json(key)))) if key.cred_id().as_slice() == id => (rev, key),
        Ok(_) => return denied(),
        Err(_) => return unavailable(),
    };
    let Ok(proof) = admin.webauthn.finish_discoverable_authentication(
        &credential,
        authentication,
        &[DiscoverableKey::from(key)],
    ) else {
        return denied();
    };
    if !proof.user_verified() || proof.cred_id().as_slice() != id || Instant::now() >= until {
        return denied();
    }
    let Some(session) = browser::random() else {
        return unavailable();
    };
    let Ok(mut tx) = s.pool.begin().await else {
        return unavailable();
    };
    let issued = sqlx::query_as::<_, (Option<Uuid>, i64)>(
        "SELECT * FROM relay_hosted.complete_owner_passkey_login($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(&s.origin)
    .bind(user)
    .bind(id)
    .bind(epochs.installation_epoch)
    .bind(epochs.user_epoch)
    .bind(epochs.login_revision)
    .bind(revision)
    .bind(epochs.deadline_ms)
    .bind(i64::from(proof.counter()))
    .bind(proof.backup_state())
    .bind(proof.backup_eligible())
    .bind(admin.session_tag(&session).as_ref())
    .fetch_optional(&mut *tx)
    .await;
    if issued.is_err()
        || commit_sign_in(tx, admin, previous, matches!(issued, Ok(Some((None, _)))))
            .await
            .is_err()
    {
        return unavailable();
    }
    match issued {
        Ok(Some((None, _))) => {
            device
                .record(&s.pool, &admin.session_tag(&session), true)
                .await;
            signed_in(&session)
        }
        Ok(Some((Some(factor), deadline_ms))) => require_second_factor(
            admin,
            user,
            Source::Passkey(id.to_vec()),
            epochs,
            factor,
            deadline_ms,
            None,
        ),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

async fn commit_sign_in(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    admin: &Admin,
    previous: Option<Token>,
    signed_in: bool,
) -> Result<(), sqlx::Error> {
    if signed_in && let Some(previous) = previous {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.end_admin_session($1)")
            .bind(admin.session_tag(&previous).as_ref())
            .fetch_one(&mut *tx)
            .await?;
    }
    tx.commit().await
}

pub(super) fn require_second_factor(
    admin: &Admin,
    owner: Uuid,
    source: Source,
    epochs: Epochs,
    factor: Uuid,
    deadline_ms: i64,
    destination: Option<&str>,
) -> Response {
    if admin.totp.is_none() {
        return unavailable();
    }
    let Some(next) = browser::random() else {
        return unavailable();
    };
    let phase = Phase::Totp(SecondFactor {
        owner,
        source,
        epochs,
        factor,
        deadline_ms,
        checks: totp::CodeChecks::default(),
    });
    if !admin.attempts.book.lock().unwrap().insert(
        &next,
        Pending {
            phase,
            until: Instant::now() + LIFE,
        },
    ) {
        return busy();
    }
    let mut data = serde_json::json!({"second_factor_required": true});
    if let Some(destination) = destination {
        data["destination"] = destination.into();
    }
    let mut r = http::success(data);
    browser::set(&mut r, ATTEMPT, Some(&next), LIFE.as_secs() as u32);
    r
}

pub(super) async fn first_owner(State(s): State<App>, headers: HeaderMap) -> Response {
    if !s.origin.starts_with("https://") || !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    let Some(proof) = browser::cookie(&headers, browser::FIRST_OWNER) else {
        return denied();
    };
    let (Some(admin), Some(session)) = (&s.auth, browser::random()) else {
        return unavailable();
    };
    let Ok(mut tx) = s.pool.begin().await else {
        return unavailable();
    };
    let issued =
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.complete_first_owner_login($1,$2,$3)")
            .bind(&s.origin)
            .bind(browser::first_owner_proof(&proof).as_ref())
            .bind(admin.session_tag(&session).as_ref())
            .fetch_one(&mut *tx)
            .await;
    let Ok(issued) = issued else {
        return unavailable();
    };
    if commit_sign_in(tx, admin, browser::cookie(&headers, SESSION), issued)
        .await
        .is_err()
    {
        return unavailable();
    }
    let mut response = if issued {
        SessionDevice::read(&headers)
            .record(&s.pool, &admin.session_tag(&session), true)
            .await;
        signed_in(&session)
    } else {
        denied()
    };
    browser::set(&mut response, browser::FIRST_OWNER, None, 0);
    response
}

fn signed_in(session: &Token) -> Response {
    let mut r = http::success(serde_json::json!({"signed_in": true}));
    browser::set(&mut r, ATTEMPT, None, 0);
    browser::set(&mut r, SESSION, Some(session), 8 * 3600);
    r
}

pub(super) async fn second_factor(State(s): State<App>, req: Request) -> Response {
    let (admin, token, pending) = match take_attempt(&s, req.headers(), totp::expired) {
        Ok(attempt) => attempt,
        Err(error) => return error.into_response(),
    };
    let Pending {
        phase: Phase::Totp(first),
        until,
    } = pending
    else {
        return totp::expired();
    };
    let Some(key) = &admin.totp else {
        return unavailable();
    };
    let retry = |mut first: SecondFactor| {
        if !first.checks.retry_after_failure() {
            return totp::limited();
        }
        let kept = admin.attempts.book.lock().unwrap().insert(
            &token,
            Pending {
                phase: Phase::Totp(first),
                until,
            },
        );
        if kept {
            totp::invalid()
        } else {
            totp::expired()
        }
    };
    let previous = browser::cookie(req.headers(), SESSION);
    let device = SessionDevice::read(req.headers());
    let Some(totp::LoginCode { code }) = crate::setup::credential(req).await else {
        return retry(first);
    };
    if Instant::now() >= until {
        return totp::expired();
    }
    let step = match totp::check_current(&s, key, first.owner, first.factor, &code).await {
        Ok(Some(step)) => step,
        Ok(None) => return retry(first),
        Err(response) => return response.into_response(),
    };
    let Some(session) = browser::random() else {
        return unavailable();
    };
    let (credential, identity) = match &first.source {
        Source::Passkey(id) => (Some(id.as_slice()), None),
        Source::Identity(id) => (None, Some(*id)),
    };
    let Ok(mut tx) = s.pool.begin().await else {
        return unavailable();
    };
    let outcome = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.finish_owner_totp_login($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
    )
    .bind(&s.origin)
    .bind(first.owner)
    .bind(credential)
    .bind(identity)
    .bind(first.epochs.installation_epoch)
    .bind(first.epochs.user_epoch)
    .bind(first.epochs.login_revision)
    .bind(first.factor)
    .bind(first.deadline_ms)
    .bind(step)
    .bind(admin.session_tag(&session).as_ref())
    .fetch_one(&mut *tx)
    .await;
    if outcome.is_err()
        || commit_sign_in(
            tx,
            admin,
            previous,
            matches!(outcome.as_deref(), Ok("signed_in")),
        )
        .await
        .is_err()
    {
        return unavailable();
    }
    match outcome.as_deref() {
        Ok("signed_in") => {
            device
                .record(&s.pool, &admin.session_tag(&session), true)
                .await;
            signed_in(&session)
        }
        Ok("invalid") => retry(first),
        Ok("expired") => totp::expired(),
        _ => unavailable(),
    }
}

pub(super) async fn cancel(State(s): State<App>, headers: HeaderMap) -> Response {
    if !browser::same_origin(&headers, &s.origin) {
        return forbidden();
    }
    if let (Some(admin), Some(attempt)) = (&s.auth, browser::cookie(&headers, ATTEMPT)) {
        admin.attempts.book.lock().unwrap().take(&attempt);
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    browser::set(&mut r, ATTEMPT, None, 0);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_budget_cannot_be_reset_by_consuming_or_replacing_a_cookie() {
        let mut book = Book::default();
        let start = Instant::now();
        for _ in 0..CAP {
            assert!(book.budget(start));
        }
        assert!(!book.budget(start + LIFE - Duration::from_nanos(1)));
        assert!(book.budget(start + LIFE));
        assert_eq!(book.starts.len(), 1);
    }
}
