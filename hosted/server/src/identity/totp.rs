use super::*;
use crate::authenticator::{self, SEED_BYTES};
use axum::extract::Request;
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};
use zenith_relay_vault_envelope::Envelope;
use zeroize::{Zeroize, Zeroizing};

pub(super) const CHALLENGE: &str = "__Host-relay_customer_totp";
const ACCOUNT_PATH: &str = "/api/hosted/v1/account/totp";
const LOGIN_PATH: &str = "/api/hosted/v1/auth/customer/totp";
pub(super) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    pub(super) fn derive(root: &[u8]) -> Self {
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, root),
            b"relay-hosted:customer-totp-key:v1",
        );
        Self(Zeroizing::new(tag.as_ref().try_into().expect("SHA256")))
    }

    fn recovery(&self, factor: Uuid, code: &[u8; 16]) -> hmac::Tag {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.0.as_ref());
        let mut tag = hmac::Context::with_key(&key);
        tag.update(b"relay-hosted:customer-totp-recovery:v1");
        tag.update(factor.as_bytes());
        tag.update(code);
        tag.sign()
    }
}

fn context(origin: &str, id: Uuid) -> Vec<u8> {
    [
        b"relay-hosted:customer-totp:v1",
        id.as_bytes().as_slice(),
        origin.as_bytes(),
    ]
    .concat()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    code: Option<String>,
    enrollment: Option<Uuid>,
}

impl Drop for Proof {
    fn drop(&mut self) {
        self.code.zeroize();
    }
}

#[derive(Default)]
struct Accepted {
    step: Option<i64>,
    recovery: Option<hmac::Tag>,
}

impl Proof {
    fn verify(
        &self,
        s: &App,
        c: &Customer,
        factor: Uuid,
        seed: &[u8],
        allow_recovery: bool,
    ) -> http::ResponseResult<Accepted> {
        let code = self.code.as_deref().ok_or_else(invalid)?;
        if authenticator::is_code(code) {
            let aad = context(&s.origin, factor);
            let auth =
                authenticator::open_verifier(&c.totp_key.0, &aad, seed).ok_or_else(unavailable)?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| unavailable())?;
            return authenticator::verified_step(&auth, code, now.as_secs())
                .map(|step| Accepted {
                    step: Some(step),
                    recovery: None,
                })
                .ok_or_else(|| invalid().into());
        }
        if allow_recovery && code.len() == 32 {
            let mut decoded = Zeroizing::new([0; 16]);
            if hex::decode_to_slice(code, &mut *decoded).is_ok() {
                return Ok(Accepted {
                    step: None,
                    recovery: Some(c.totp_key.recovery(factor, &decoded)),
                });
            }
        }
        Err(invalid().into())
    }
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "customer_totp_invalid",
        "Invalid, expired or used code.",
    )
}

fn rejected(outcome: &str) -> Response {
    match outcome {
        "denied" => denied(),
        "wrong_account" => http::error(
            StatusCode::CONFLICT,
            "customer_totp_wrong_account",
            "Use the sign-in account linked to this profile.",
        ),
        "expired" | "changed" => http::error(
            StatusCode::CONFLICT,
            "customer_totp_expired",
            "Verification expired. Start again.",
        ),
        "code_required" => http::error(
            StatusCode::CONFLICT,
            "customer_totp_code_required",
            "Enter an authenticator code to continue.",
        ),
        "limited" => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "customer_totp_limited",
            "Too many attempts. Try again later.",
        ),
        _ => unavailable(),
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(ACCOUNT_PATH, get(status))
        .route("/api/hosted/v1/account/totp/begin", post(begin))
        .route("/api/hosted/v1/account/totp/prepare", post(prepare))
        .route("/api/hosted/v1/account/totp/enable", post(enable))
        .route("/api/hosted/v1/account/totp/disable", post(disable))
        .route(LOGIN_PATH, post(login))
}

async fn status(State(s): State<App>, headers: HeaderMap) -> Response {
    let auth = match credential(&s, &headers, false) {
        Ok(auth) => auth,
        Err(e) => return e.response(),
    };
    match auth
        .query_as::<(bool, bool)>("SELECT * FROM relay_hosted.customer_totp_status($1,$2,$3,$4)")
        .fetch_optional(&s.pool)
        .await
    {
        Ok(Some((enabled, can_unlink))) => {
            http::success(json!({"enabled":enabled,"can_unlink_without_code":can_unlink}))
        }
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Begin {
    locale: email::Locale,
    email: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Method {
    method: Option<String>,
    digest: Option<Vec<u8>>,
    recipient: Option<Vec<u8>>,
    enabled: bool,
}

async fn begin(State(s): State<App>, req: Request) -> http::ResponseResult {
    let headers = req.headers().clone();
    let auth = credential(&s, &headers, true)?;
    let c = s.customer.as_ref().expect("checked customer");
    let start = start_attempt(c, &headers)?;
    let form = crate::setup::credential::<Begin>(req)
        .await
        .ok_or_else(invalid)?;
    let context = open_login(&s, c, false).await?;
    let methods = [email::METHOD, "google", "telegram", "oidc"]
        .into_iter()
        .filter(|&method| {
            if method == email::METHOD {
                c.email.is_some()
            } else {
                c.providers.iter().any(|p| p.method().name() == method)
            }
        })
        .collect::<Vec<_>>();
    let chosen = auth
        .query_as::<Method>("SELECT * FROM relay_hosted.customer_totp_method($1,$2,$3,$4,$5)")
        .bind(methods)
        .fetch_optional(&s.pool)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(denied)?;
    if chosen.enabled {
        return Err(rejected("changed").into());
    }
    let method = chosen.method.ok_or_else(|| {
        http::error(
            StatusCode::CONFLICT,
            "customer_totp_no_method",
            "No linked sign-in method is available.",
        )
    })?;
    let purpose = Purpose::Totp {
        session: *auth.session_tag(),
    };
    let prepare = |provider| PreparedLogin::new(start, provider, context, purpose, false, &headers);
    if method == email::METHOD {
        let email = c.email.as_ref().ok_or_else(unavailable)?;
        let digest = chosen.digest.as_deref().ok_or_else(unavailable)?;
        let to = if let Some(raw) = &form.email {
            Some(email.linked_address(raw, digest)?)
        } else {
            email.recipient(digest, chosen.recipient.as_deref())?
        };
        let Some(to) = to else {
            return Ok(http::success(json!({"address_required":true})));
        };
        return email
            .send_proof(&s, c, &headers, prepare(method)?, to, form.locale)
            .await;
    }
    let provider = c
        .providers
        .iter()
        .find(|p| p.method().name() == method)
        .ok_or_else(unavailable)?;
    Ok(prepare(provider.route())?.authorize(c, &headers, provider))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    confirmation: Uuid,
}

async fn prepare(State(s): State<App>, req: Request) -> http::ResponseResult {
    let headers = req.headers().clone();
    let auth = credential(&s, &headers, true)?;
    let input = crate::setup::credential::<Prepare>(req)
        .await
        .ok_or_else(|| rejected("expired"))?;
    let c = s.customer.as_ref().expect("checked customer");
    let ticket = c
        .confirmations
        .take(
            &headers,
            Action::Totp,
            auth.session_tag(),
            input.confirmation,
        )
        .ok_or_else(|| rejected("expired"))?;
    let factor = Uuid::new_v4();
    let (Some(raw), Some(recovery_raw)) = (browser::random(), browser::random()) else {
        return Err(unavailable().into());
    };
    let seed: &[u8; SEED_BYTES] = raw[..SEED_BYTES].try_into().expect("TOTP seed length");
    let recovery = (&recovery_raw[..16]).try_into().expect("16 bytes");
    let aad = context(&s.origin, factor);
    let Ok(sealed) = Envelope::Hosted(&aad).seal(&c.totp_key.0, seed) else {
        return Err(unavailable().into());
    };
    let Some(totp) = authenticator::enrollment(&s.origin, seed, &s.display_name, false) else {
        return Err(unavailable().into());
    };
    let Some(qr) = authenticator::qr(&totp) else {
        return Err(unavailable().into());
    };
    let result = ticket
        .fence
        .write(&s.pool, async |tx| {
            let outcome = auth
                .query_scalar::<String>(
                    "SELECT relay_hosted.prepare_customer_totp($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
                )
                .bind(factor)
                .bind(sealed)
                .bind(c.totp_key.recovery(factor, recovery).as_ref())
                .bind(ticket.method.name())
                .bind(ticket.proof.digest.as_slice())
                .bind(ticket.context.revision)
                .bind(ticket.context.deadline_ms)
                .fetch_one(&mut *tx)
                .await?;
            if outcome == "ready" {
                email::remember(tx, c.provider_id(), &ticket.proof).await?;
            }
            Ok(outcome)
        })
        .await;
    let mut response = match result.as_ref().map(|row| row.as_deref()) {
        Some(Ok("ready")) => http::success(json!({
            "enrollment":factor,"secret":totp.secret().to_base32(),"qr":qr,
            "recovery_code":hex::encode(recovery),
        })),
        Some(Ok(outcome)) => rejected(outcome),
        None => rejected("expired"),
        Some(Err(_)) => unavailable(),
    };
    browser::set(&mut response, confirmation::COOKIE, None, 0);
    Ok(response)
}

type Claim = (String, Option<Uuid>, Option<Uuid>, Option<Vec<u8>>);

fn claim(result: Result<Claim, sqlx::Error>) -> http::ResponseResult<(Uuid, Vec<u8>)> {
    match result {
        Ok((outcome, Some(_), Some(factor), Some(seed))) if outcome == "ready" => {
            Ok((factor, seed))
        }
        Ok((outcome, _, _, _)) => Err(rejected(&outcome).into()),
        Err(_) => Err(unavailable().into()),
    }
}

async fn enable(State(s): State<App>, req: Request) -> Response {
    change(s, req, true).await
}
async fn disable(State(s): State<App>, req: Request) -> Response {
    change(s, req, false).await
}

async fn change(s: App, req: Request, enabling: bool) -> Response {
    let auth = match credential(&s, req.headers(), true) {
        Ok(auth) => auth,
        Err(e) => return e.response(),
    };
    let Some(proof) = crate::setup::credential::<Proof>(req).await else {
        return invalid();
    };
    if enabling != proof.enrollment.is_some() {
        return rejected("expired");
    }
    let (factor, accepted) = if proof.code.is_none() {
        if enabling {
            return invalid();
        }
        (None, Accepted::default())
    } else {
        let c = s.customer.as_ref().expect("checked customer");
        let (factor, seed) = match claim(
            auth.query_as("SELECT * FROM relay_hosted.claim_customer_totp_change($1,$2,$3,$4,$5)")
                .bind(enabling)
                .fetch_one(&s.pool)
                .await,
        ) {
            Ok(row) => row,
            Err(response) => return response.into_response(),
        };
        if enabling && proof.enrollment != Some(factor) {
            return rejected("expired");
        }
        match proof.verify(&s, c, factor, &seed, !enabling) {
            Ok(value) => (Some(factor), value),
            Err(response) => return response.into_response(),
        }
    };
    match auth
        .query_scalar::<bool>(
            "SELECT relay_hosted.apply_customer_totp_change($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(factor)
        .bind(enabling)
        .bind(accepted.step)
        .bind(accepted.recovery.as_ref().map(|v| v.as_ref()))
        .fetch_one(&s.pool)
        .await
    {
        Ok(true) => http::success(json!({"enabled":enabling})),
        Ok(false) if factor.is_none() => rejected("code_required"),
        Ok(false) => invalid(),
        Err(_) => unavailable(),
    }
}

async fn login(State(s): State<App>, req: Request) -> Response {
    if !browser::same_origin(req.headers(), &s.origin) {
        return forbidden();
    }
    let (Some(c), Some(challenge)) = (&s.customer, browser::cookie(req.headers(), CHALLENGE))
    else {
        return rejected("expired");
    };
    let device = SessionDevice::read(req.headers());
    let Some(proof) = crate::setup::credential::<Proof>(req).await else {
        return invalid();
    };
    if proof.enrollment.is_some() || proof.code.is_none() {
        return invalid();
    }
    let tag = c.totp_challenge_tag(&challenge);
    let (factor, seed) = match claim(
        sqlx::query_as("SELECT * FROM relay_hosted.claim_customer_totp_login($1,$2,$3)")
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(c.browser_instance)
            .fetch_one(&s.pool)
            .await,
    ) {
        Ok(row) => row,
        Err(response) => return response.into_response(),
    };
    let accepted = match proof.verify(&s, c, factor, &seed, true) {
        Ok(value) => value,
        Err(response) => return response.into_response(),
    };
    let Some(token) = browser::random() else {
        return unavailable();
    };
    let session = c.tag(b"customer-session-v1", &token);
    match sqlx::query_scalar::<_, bool>(
        "SELECT relay_hosted.complete_customer_totp_login($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(c.browser_instance)
    .bind(session.as_ref())
    .bind(factor)
    .bind(accepted.step)
    .bind(accepted.recovery.as_ref().map(|v| v.as_ref()))
    .fetch_one(&s.pool)
    .await
    {
        Ok(true) => {
            device.record(&s.pool, &session, false).await;
            let mut response = http::success(json!({"signed_in":true}));
            browser::set(&mut response, SESSION, Some(&token), 8 * 3600);
            browser::set(&mut response, CHALLENGE, None, 0);
            response
        }
        Ok(false) => invalid(),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_key_is_bound_to_the_factor() {
        let key = Key::derive(&[4; 32]);
        let id = Uuid::new_v4();
        assert_eq!(
            key.recovery(id, &[3; 16]).as_ref(),
            Key::derive(&[4; 32]).recovery(id, &[3; 16]).as_ref()
        );
        assert_ne!(
            key.recovery(id, &[3; 16]).as_ref(),
            key.recovery(Uuid::new_v4(), &[3; 16]).as_ref()
        );
    }
}
