//! Owner-only authenticator enrollment and code verification.
use super::*;
use crate::authenticator::{self, SEED_BYTES};
use axum::extract::Path;
use confirmation::Context;
use ring::rand::SecureRandom;
use serde::Deserialize;
use serde_json::json;
use std::{
    env,
    path::Path as FilePath,
    time::{Instant, SystemTime},
};
use totp_rs::Totp;
use uuid::Uuid;
use zenith_relay_vault_envelope::Envelope;
use zeroize::{Zeroize, Zeroizing};

const CHECKS_PER_ATTEMPT: u8 = 5;

pub(super) struct CodeChecks(u8);

impl Default for CodeChecks {
    fn default() -> Self {
        Self(CHECKS_PER_ATTEMPT)
    }
}

impl CodeChecks {
    /// The final failed check consumes the attempt instead of restoring it.
    pub(super) fn retry_after_failure(&mut self) -> bool {
        self.0 = self.0.saturating_sub(1);
        self.0 > 0
    }
}

pub(super) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self(Zeroizing::new([31; 32]))
    }

    pub(super) fn configured() -> Result<Option<Self>, &'static str> {
        env::var_os("ZENITH_RELAY_HOSTED_OWNER_TOTP_KEY_FILE")
            .map(|file| {
                crate::vault::read_operator_key(FilePath::new(&file))
                    .map(Self)
                    .map_err(|_| "owner TOTP key file is not a protected 32-byte key")
            })
            .transpose()
    }

    pub(super) fn seal(
        &self,
        origin: &str,
        owner: Uuid,
        factor: Uuid,
        seed: &[u8; SEED_BYTES],
    ) -> Option<Vec<u8>> {
        Envelope::Hosted(&context(origin, owner, factor))
            .seal(&self.0, seed)
            .ok()
    }

    fn open(&self, s: &App, owner: Uuid, factor: Uuid, seed: &[u8]) -> Option<Totp> {
        let context = context(&s.origin, owner, factor);
        let plain = Envelope::Hosted(&context).open(&self.0, seed).ok()?;
        let secret: &[u8; SEED_BYTES] = plain.as_slice().try_into().ok()?;
        authenticator::verifier(secret)
    }
}

fn context(origin: &str, owner: Uuid, factor: Uuid) -> Vec<u8> {
    [
        &b"relay-hosted:owner-totp:v1"[..],
        owner.as_bytes(),
        factor.as_bytes(),
        origin.as_bytes(),
    ]
    .concat()
}

#[derive(Deserialize)]
#[serde(transparent)]
pub(super) struct Code(String);

impl Drop for Code {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoginCode {
    pub(super) code: Code,
}

pub(super) fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "owner_totp_invalid",
        "Code is invalid, expired or already used.",
    )
}

pub(super) fn expired() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "owner_totp_expired",
        "Authenticator verification expired. Start again.",
    )
}

pub(super) fn limited() -> Response {
    http::error(
        StatusCode::TOO_MANY_REQUESTS,
        "owner_totp_rate_limited",
        "Too many code checks. Try again later.",
    )
}

pub(super) async fn check_current(
    s: &App,
    key: &Key,
    owner: Uuid,
    factor: Uuid,
    code: &Code,
) -> http::ResponseResult<Option<i64>> {
    if !authenticator::is_code(&code.0) {
        return Ok(None);
    }
    let request = sqlx::query_as::<_, (String, Option<Vec<u8>>, Option<i64>)>(
        "SELECT * FROM relay_hosted.claim_owner_totp_check($1,$2,$3)",
    )
    .bind(&s.origin)
    .bind(owner)
    .bind(factor)
    .fetch_optional(&s.pool)
    .await;
    match request {
        Ok(None) => Err(expired().into()),
        Ok(Some((status, _, _))) if status == "limited" => Err(limited().into()),
        Ok(Some((status, Some(sealed), Some(time)))) if status == "ready" && time >= 0 => {
            let totp = key
                .open(s, owner, factor, &sealed)
                .ok_or_else(unavailable)?;
            Ok(authenticator::verified_step(&totp, &code.0, time as u64))
        }
        _ => Err(unavailable().into()),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Intent {
    Enable,
    Replace,
    Disable,
}

pub(super) struct Enrollment {
    previous: Option<Uuid>,
    replacement: Option<Replacement>,
    checks: CodeChecks,
}

struct Replacement {
    id: Uuid,
    sealed: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Codes {
    current_code: Option<Code>,
    new_code: Option<Code>,
}

pub(super) async fn settings(s: &App, tag: &hmac::Tag) -> http::ResponseResult<Option<Uuid>> {
    // The authorized row can contain a NULL factor. Keep it distinct from no row.
    let (factor,): (Option<Uuid>,) = projection::required(
        projection::scalar(
            s,
            tag,
            db::current_installation_query!(closed
                "(SELECT ROW(v.factor_id) FROM relay_hosted.owner_totp_settings($1,$4) v)"
            ),
            std::convert::identity,
        )
        .await,
    )?;
    Ok(factor)
}

pub(super) async fn read(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &headers)?;
    let factor = settings(&s, owner.tag()).await?;
    Ok(http::success(
        json!({"enabled":factor.is_some(),"available":owner.admin.totp.is_some()}),
    ))
}

pub(super) async fn options(State(s): State<App>, req: Request) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, req.headers()) {
        Ok(proof) => proof,
        Err(e) => return e.response(),
    };
    let Some(key) = &admin.totp else {
        return unavailable();
    };
    let Some(intent) = crate::setup::credential::<Intent>(req).await else {
        return http::error(
            StatusCode::BAD_REQUEST,
            "invalid_totp_change",
            "Invalid authenticator change.",
        );
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let (ctx, previous) = match confirmation::action_context(&s, tag).await {
        Ok((ctx, factor, _)) if factor.is_none() == matches!(intent, Intent::Enable) => {
            (ctx, factor)
        }
        Ok(_) => return changed(),
        Err(response) => return response.into_response(),
    };
    if !admin.totp_enrollments.reserve(Instant::now()) {
        return limited();
    }
    let (replacement, setup) = if matches!(intent, Intent::Disable) {
        (None, None)
    } else {
        let mut secret = Zeroizing::new([0; SEED_BYTES]);
        if SystemRandom::new().fill(secret.as_mut()).is_err() {
            return unavailable();
        }
        let factor = Uuid::new_v4();
        let Some(sealed) = key.seal(&s.origin, ctx.owner, factor, &secret) else {
            return unavailable();
        };
        let Some(auth) = authenticator::enrollment(&s.origin, &secret, &s.display_name, true)
        else {
            return unavailable();
        };
        let Some(qr) = authenticator::qr(&auth) else {
            return unavailable();
        };
        (
            Some(Replacement { id: factor, sealed }),
            Some(json!({"secret":auth.secret().to_base32(),"qr":qr})),
        )
    };
    if ctx.timeout().is_none() {
        return expired();
    }
    let id = admin.totp_enrollments.issue(
        ctx,
        Enrollment {
            previous,
            replacement,
            checks: CodeChecks::default(),
        },
    );
    http::success(json!({
        "enrollment_id":id,"current_code_required":previous.is_some(),"setup":setup,
    }))
}

pub(super) async fn apply(State(s): State<App>, Path(id): Path<String>, req: Request) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, req.headers()) {
        Ok(proof) => proof,
        Err(e) => return e.response(),
    };
    let Some(key) = &admin.totp else {
        return unavailable();
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return expired();
    };
    let Some((ctx, flow)) = admin.totp_enrollments.take(id, &tag, Instant::now()) else {
        return expired();
    };
    let retry = |ctx: Context, mut flow: Enrollment| {
        if !flow.checks.retry_after_failure() {
            return limited();
        }
        admin.totp_enrollments.retain(id, ctx, flow);
        invalid()
    };
    let Some(codes) = crate::setup::credential::<Codes>(req).await else {
        return retry(ctx, flow);
    };
    if ctx.timeout().is_none() {
        return expired();
    }
    match settings(&s, &ctx.tag).await {
        Ok(factor) if factor == flow.previous => (),
        Ok(_) => return changed(),
        Err(response) => return response.into_response(),
    }
    let current_step = match (flow.previous, &codes.current_code) {
        (Some(factor), Some(code)) => match check_current(&s, key, ctx.owner, factor, code).await {
            Ok(Some(step)) => Some(step),
            Ok(None) => return retry(ctx, flow),
            Err(response) => return response.into_response(),
        },
        (None, None) => None,
        _ => return retry(ctx, flow),
    };
    let new_step = match (&flow.replacement, &codes.new_code) {
        (Some(proposed), Some(code)) => {
            let Ok(now) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
                return unavailable();
            };
            let Some(totp) = key.open(&s, ctx.owner, proposed.id, &proposed.sealed) else {
                return unavailable();
            };
            match authenticator::verified_step(&totp, &code.0, now.as_secs()) {
                Some(step) => Some(step),
                None => return retry(ctx, flow),
            }
        }
        (None, None) => None,
        _ => return retry(ctx, flow),
    };
    let approval_id = match confirmation::issue(
        &s,
        &ctx,
        flow.previous,
        current_step,
        ("owner_totp", None),
    )
    .await
    {
        Ok(id) => id,
        Err(response) if response.status() == StatusCode::BAD_REQUEST => return retry(ctx, flow),
        Err(response) => return response.into_response(),
    };
    let applied = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.change_owner_totp($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(&s.origin)
    .bind(ctx.tag.as_ref())
    .bind(ctx.owner)
    .bind(flow.previous)
    .bind(flow.replacement.as_ref().map(|v| v.id))
    .bind(flow.replacement.as_ref().map(|v| v.sealed.as_slice()))
    .bind(new_step)
    .bind(approval_id)
    .bind(ctx.deadline_ms)
    .fetch_one(&s.pool)
    .await;
    match applied.as_deref() {
        Ok("applied") => {
            let mut r = http::success(json!({"applied":true,"enabled":flow.replacement.is_some()}));
            browser::set(&mut r, SESSION, None, 0);
            browser::set(&mut r, ATTEMPT, None, 0);
            r
        }
        Ok("denied") => denied(),
        Ok("expired") => expired(),
        Ok("changed") => changed(),
        Ok("invalid") => retry(ctx, flow),
        _ => unavailable(),
    }
}

pub(super) async fn cancel(
    State(s): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (admin, tag) = match owner_mutation_context(&s, &headers) {
        Ok(proof) => proof,
        Err(e) => return e.response(),
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return expired();
    };
    admin.totp_enrollments.take(id, &tag, Instant::now());
    StatusCode::NO_CONTENT.into_response()
}

fn changed() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "owner_totp_changed",
        "Owner security settings changed. Start again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_code_checks_exhaust_an_attempt_after_five_tries() {
        let mut checks = CodeChecks::default();
        for retry in [true, true, true, true, false, false] {
            assert_eq!(checks.retry_after_failure(), retry);
        }
    }

    #[test]
    fn ciphertext_is_bound_to_the_owner_factor_and_origin() {
        let key = ring::rand::generate::<[u8; 32]>(&ring::rand::SystemRandom::new())
            .unwrap()
            .expose();
        let owner = Uuid::new_v4();
        let factor = Uuid::new_v4();
        let origin = "https://relay.example";
        let aad = context(origin, owner, factor);
        let sealed = Envelope::Hosted(&aad).seal(&key, &[3; SEED_BYTES]).unwrap();
        assert_eq!(
            Envelope::Hosted(&aad)
                .open(&key, &sealed)
                .unwrap()
                .as_slice(),
            &[3; SEED_BYTES]
        );
        for other in [
            context(origin, owner, Uuid::new_v4()),
            context(origin, Uuid::new_v4(), factor),
            context("https://other.example", owner, factor),
        ] {
            assert!(Envelope::Hosted(&other).open(&key, &sealed).is_err());
        }
    }
}
