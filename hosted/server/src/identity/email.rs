mod message;

use super::*;
use axum::extract::Request;
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    transport::smtp::authentication::Credentials,
};
pub(super) use message::Locale;
use serde::Deserialize;
use std::{collections::HashMap, path::Path, sync::Mutex};
use zenith_relay_vault_envelope::Envelope;
use zeroize::Zeroizing;

pub(super) const METHOD: &str = "email";
const RESEND_DELAY: Duration = Duration::from_secs(30);
const SEND_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Deserialize)]
#[serde(tag = "delivery", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Settings {
    #[cfg(feature = "local-account-workspace")]
    Preview,
    Smtp {
        host: String,
        port: Option<u16>,
        #[serde(default)]
        starttls: bool,
        from: String,
        username: String,
    },
}

impl Settings {
    pub(super) fn validate(&self, site: &url::Url) -> Result<(), &'static str> {
        if site.scheme() != "https" {
            return Err("email sign-in requires an HTTPS site");
        }
        match self {
            #[cfg(feature = "local-account-workspace")]
            Self::Preview => crate::auth::local_accounts::local_origin(site.as_str())
                .then_some(())
                .ok_or("email preview requires a localhost HTTPS site"),
            Self::Smtp {
                host,
                port,
                from,
                username,
                ..
            } => {
                if !dns_name(host)
                    || *port == Some(0)
                    || address(from).is_none()
                    || username.is_empty()
                    || username.len() > 254
                    || !username.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err("invalid SMTP configuration");
                }
                Ok(())
            }
        }
    }
}

enum Delivery {
    #[cfg(feature = "local-account-workspace")]
    Preview,
    Smtp {
        transport: Box<AsyncSmtpTransport<Tokio1Executor>>,
        from: Address,
    },
}

pub(super) struct Email {
    delivery: Delivery,
    subject: hmac::Key,
    recipient_key: Zeroizing<[u8; 32]>,
    recent: Mutex<HashMap<[u8; 32], Instant>>,
}

impl Email {
    pub(super) fn configured(
        settings: &Settings,
        dist: Option<&Path>,
        key: &[u8; 32],
        binding: &[u8],
    ) -> Result<Self, &'static str> {
        let delivery = match settings {
            #[cfg(feature = "local-account-workspace")]
            Settings::Preview => Delivery::Preview,
            Settings::Smtp {
                host,
                port,
                starttls,
                from,
                username,
            } => {
                let password = crate::config::private_credential(
                    "ZENITH_RELAY_HOSTED_CUSTOMER_SMTP_PASSWORD_FILE",
                    dist,
                )
                .ok_or("invalid private SMTP password file")?;
                let from = address(from).ok_or("invalid SMTP sender")?;
                let options = if *starttls {
                    AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host)
                } else {
                    AsyncSmtpTransport::<Tokio1Executor>::relay(host)
                };
                let mut options = options.map_err(|_| "invalid SMTP relay")?;
                if let Some(port) = port {
                    options = options.port(*port);
                }
                Delivery::Smtp {
                    transport: Box::new(
                        options
                            .credentials(Credentials::new(username.clone(), password.to_string()))
                            .timeout(Some(SEND_TIMEOUT))
                            .build(),
                    ),
                    from,
                }
            }
        };
        let root = hmac::Key::new(hmac::HMAC_SHA256, key);
        let subject = oidc::tag(&root, &[b"customer-email-subject-v1", binding]);
        Ok(Self {
            delivery,
            subject: hmac::Key::new(hmac::HMAC_SHA256, &subject),
            recipient_key: Zeroizing::new(oidc::tag(
                &root,
                &[b"customer-email-recipient-v1", binding],
            )),
            recent: Mutex::default(),
        })
    }

    pub(super) fn is_preview(&self) -> bool {
        match self.delivery {
            #[cfg(feature = "local-account-workspace")]
            Delivery::Preview => true,
            Delivery::Smtp { .. } => false,
        }
    }

    fn digest(&self, email: &Address) -> [u8; 32] {
        oidc::tag(&self.subject, &[b"address", email.to_string().as_bytes()])
    }

    fn proof(&self, email: &Address) -> http::ResponseResult<VerifiedProof> {
        let digest = self.digest(email);
        let mailbox = Zeroizing::new(email.to_string());
        let sealed = Envelope::Hosted(&digest)
            .seal(&self.recipient_key, mailbox.as_bytes())
            .map_err(|_| unavailable())?;
        Ok(VerifiedProof {
            digest,
            mail_recipient: Some(sealed),
            display_name: Some(email.user().into()),
            email_name: None,
        })
    }

    pub(super) fn recipient(
        &self,
        digest: &[u8],
        sealed: Option<&[u8]>,
    ) -> http::ResponseResult<Option<Address>> {
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let raw = Envelope::Hosted(digest)
            .open(&self.recipient_key, sealed)
            .map_err(|_| unavailable())?;
        let to = std::str::from_utf8(&raw)
            .ok()
            .and_then(address)
            .ok_or_else(unavailable)?;
        if !bool::from(self.digest(&to).as_slice().ct_eq(digest)) {
            return Err(unavailable().into());
        }
        Ok(Some(to))
    }

    pub(super) fn linked_address(&self, raw: &str, digest: &[u8]) -> http::ResponseResult<Address> {
        let to = address(raw).ok_or_else(invalid_address)?;
        if !bool::from(self.digest(&to).as_slice().ct_eq(digest)) {
            return Err(http::error(
                StatusCode::CONFLICT,
                "customer_totp_email_mismatch",
                "Enter the email linked to this account.",
            )
            .into());
        }
        Ok(to)
    }

    fn reserve(&self, email: &Address, now: Instant) -> Result<(), Duration> {
        let recipient = oidc::tag(
            &self.subject,
            &[
                b"send-budget",
                email.to_string().to_ascii_lowercase().as_bytes(),
            ],
        );
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|_, until| *until > now);
        if let Some(until) = recent.get(&recipient) {
            return Err(*until - now);
        }
        // The shared sign-in start budget bounds entries before this step.
        recent.insert(recipient, now + RESEND_DELAY);
        Ok(())
    }

    async fn deliver(
        &self,
        to: Address,
        brand: &str,
        message: message::SignInMessage,
    ) -> http::ResponseResult {
        match &self.delivery {
            #[cfg(feature = "local-account-workspace")]
            Delivery::Preview => Ok(http::success(json!({"sent":true,"preview":message}))),
            Delivery::Smtp { transport, from } => {
                let mail = message
                    .into_mail(from.clone(), to, brand)
                    .map_err(|_| unavailable())?;
                tokio::time::timeout(SEND_TIMEOUT, transport.send(mail))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| {
                        http::error(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "customer_email_delivery",
                            "Could not send the sign-in email.",
                        )
                    })?;
                Ok(http::success(json!({"sent":true})))
            }
        }
    }

    pub(super) async fn send_proof(
        &self,
        s: &App,
        c: &Customer,
        headers: &HeaderMap,
        prepared: PreparedLogin<'_>,
        to: Address,
        locale: Locale,
    ) -> http::ResponseResult {
        if self.is_preview() && to.domain() != "example.test" {
            return Err(http::error(
                StatusCode::BAD_REQUEST,
                "customer_email_preview_address",
                "Use an @example.test address in email preview mode.",
            )
            .into());
        }
        self.reserve(&to, Instant::now()).map_err(rate_limited)?;
        let proof = self.proof(&to)?;
        let purpose = prepared.attempt.purpose;
        let message = message::SignInMessage::render(
            &s.display_name,
            &s.origin,
            &purpose.encode_state(&prepared.state),
            locale,
            match purpose {
                Purpose::SignIn(_) | Purpose::OwnerSignIn => message::Kind::SignIn,
                Purpose::Link { .. } | Purpose::OwnerLink { .. } => message::Kind::Link,
                Purpose::Totp { .. } => message::Kind::Totp,
            },
        );
        let response = self.deliver(to, &s.display_name, message).await?;
        Ok(prepared.issue(c, headers, Exchange::Email(proof), response))
    }
}

pub(super) async fn remember(
    tx: &mut sqlx::PgConnection,
    realm: Uuid,
    proof: &VerifiedProof,
) -> Result<(), sqlx::Error> {
    if let Some(recipient) = &proof.mail_recipient {
        sqlx::query("SELECT relay_hosted.remember_customer_email($1,$2,$3)")
            .bind(realm)
            .bind(proof.digest.as_slice())
            .bind(recipient)
            .execute(tx)
            .await?;
    }
    Ok(())
}

fn dns_name(raw: &str) -> bool {
    raw.len() <= 253
        && raw.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn address(raw: &str) -> Option<Address> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let raw = raw.trim();
    let (local, domain) = raw.split_once('@')?;
    if raw.len() > 254
        || local.len() > 64
        || !domain.contains('.')
        || !dns_name(domain)
        || local.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b))
        })
    {
        return None;
    }
    Address::new(local, domain.to_ascii_lowercase()).ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Begin {
    email: String,
    locale: Locale,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Callback {
    token: String,
}

fn invalid_address() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_customer_email",
        "Enter a valid email address.",
    )
}

fn invalid_link() -> Response {
    http::error(
        StatusCode::GONE,
        "customer_email_link_expired",
        "Open a new link in the browser where you requested it.",
    )
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/auth/customer/email/begin", post(begin))
        .route(
            "/api/hosted/v1/auth/customer/email/callback",
            post(callback),
        )
}

async fn begin(
    State(s): State<App>,
    RawQuery(query): RawQuery,
    request: Request,
) -> http::ResponseResult {
    let (c, email) = configured(&s)?;
    if !browser::same_origin(request.headers(), &s.origin) {
        return Err(forbidden().into());
    }
    let headers = request.headers().clone();
    let body = crate::setup::credential::<Begin>(request)
        .await
        .ok_or_else(invalid_address)?;
    let to = address(&body.email).ok_or_else(invalid_address)?;
    let prepared = prepare_login(
        &s,
        c,
        &headers,
        query.as_deref(),
        METHOD.into(),
        Some(ProofMethod::Email),
    )
    .await?;
    email
        .send_proof(&s, c, &headers, prepared, to, body.locale)
        .await
}

async fn callback(State(s): State<App>, request: Request) -> http::ResponseResult {
    let (c, _) = configured(&s)?;
    if !browser::same_origin(request.headers(), &s.origin) {
        return Err(forbidden().into());
    }
    let cookie = browser::cookie(request.headers(), ATTEMPT).ok_or_else(invalid_link)?;
    let session = credential(&s, request.headers(), false).ok();
    let (state, totp) = crate::setup::credential::<Callback>(request)
        .await
        .and_then(|body| decode_state(&body.token))
        .ok_or_else(invalid_link)?;
    let (pending, _permit) = c
        .attempts
        .claim_matching(
            &cookie,
            &state,
            true,
            |attempt| {
                attempt.provider == METHOD
                    && attempt.purpose.is_totp() == totp
                    && match attempt.purpose {
                        Purpose::Totp { session: expected } => {
                            session.as_ref().is_some_and(|auth| {
                                bool::from(expected.as_ref().ct_eq(auth.session_tag().as_ref()))
                            })
                        }
                        _ => true,
                    }
            },
            Instant::now,
        )
        .map_err(|error| match error {
            ClaimError::Denied => invalid_link(),
            ClaimError::Busy { .. } => rate_limited(Duration::from_secs(1)),
        })?;
    let response = match authorize_finish(&s, c, &pending).await {
        Ok(()) => {
            let Exchange::Email(proof) = pending.proof else {
                return Err(invalid_link().into());
            };
            complete(
                &s,
                c,
                ProofMethod::Email,
                pending.context,
                pending.review_only,
                proof,
                pending.fence,
            )
            .await
        }
        Err(reason) => pending.context.purpose.problem(pending.review_only, reason),
    };
    let destination = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(unavailable)?;
    let mut result = http::success(json!({"continue_to":destination}));
    for cookie in response.headers().get_all(header::SET_COOKIE) {
        result
            .headers_mut()
            .append(header::SET_COOKIE, cookie.clone());
    }
    Ok(result)
}

fn configured(s: &App) -> http::ResponseResult<(&Customer, &Email)> {
    s.customer
        .as_ref()
        .and_then(|c| Some((c, c.email.as_ref()?)))
        .ok_or_else(|| http::not_found_response().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_single_mailboxes_and_only_domain_case_is_folded() {
        assert_eq!(
            address("  Alex+tag@EXAMPLE.TEST ").unwrap().to_string(),
            "Alex+tag@example.test"
        );
        for invalid in [
            "Alex <a@example.test>",
            "a@example.test,b@example.test",
            "a@example.test\r\n",
            "a@../example.test",
            "a@[127.0.0.1]",
            "a..b@example.test",
            "a@x.-example.test",
            "a@example.test@other.test",
            "a@localhost",
            "\"a\"@example.test",
        ] {
            assert!(address(invalid).is_none());
        }
    }

    #[cfg(feature = "local-account-workspace")]
    #[test]
    fn preview_requires_a_local_https_origin_and_budgets_recipient_alias_casing() {
        let settings = Settings::Preview;
        assert!(
            settings
                .validate(&url::Url::parse("https://localhost:1443").unwrap())
                .is_ok()
        );
        for origin in ["https://relay.example.test", "http://localhost:1443"] {
            assert!(
                settings
                    .validate(&url::Url::parse(origin).unwrap())
                    .is_err()
            );
        }
        let email = Email::configured(&settings, None, &[32; 32], &[5; 32]).unwrap();
        let first = address("Alex@example.test").unwrap();
        let other_case = address("alex@EXAMPLE.TEST").unwrap();
        assert_ne!(email.digest(&first), email.digest(&other_case));
        let now = Instant::now();
        assert_eq!(email.reserve(&first, now), Ok(()));
        assert_eq!(email.reserve(&other_case, now), Err(RESEND_DELAY));
        assert_eq!(email.reserve(&other_case, now + RESEND_DELAY), Ok(()));
    }
}
