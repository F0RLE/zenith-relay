//! RFC 8628 polling and public Hugging Face authorization. Issuer-specific
//! replies remain typed; only the public challenge is serializable.
use crate::scheduler::refresh::http::{
    HttpClass, HttpSendError, HttpTransportPhase, management_http_gate,
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::{Zeroize, Zeroizing};

mod credential;
pub mod github;
pub(super) mod partner;
pub use credential::{HuggingFace, StoredGrant};

pub const API_ROOT: &str = "https://router.huggingface.co/v1";
const FAILED: &str = "device authorization failed";
const EXPIRED: &str = "device authorization expired or cancelled";
const SCOPE: &str = "openid inference-api";
const PROFILE_SCOPE: &str = "openid inference-api profile";
const DEVICE: &str = "https://huggingface.co/oauth/device";
const TOKEN: &str = "https://huggingface.co/oauth/token";
const USERINFO: &str = "https://huggingface.co/oauth/userinfo";

#[derive(Deserialize)]
struct IssuedCode {
    device_code: String,
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    pub attempt_id: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in_seconds: u64,
    pub poll_after_seconds: u64,
}

#[derive(Deserialize)]
struct Token {
    access_token: String,
    token_type: String,
    expires_in: u64,
    scope: Option<String>,
    error: Option<String>,
}

pub struct Grant {
    pub token: Zeroizing<String>,
    pub expires_at_ms: u64,
    read_profile: bool,
}

impl Grant {
    /// Use the authenticated issuer, not an unverified JWT, email or label.
    pub async fn identity(&self, proxy: Option<&str>) -> Result<Identity<'_>, &'static str> {
        self.identity_with_client(&client(proxy)?).await
    }

    pub async fn identity_with_client(
        &self,
        client: &reqwest::Client,
    ) -> Result<Identity<'_>, &'static str> {
        if timestamp()? >= self.expires_at_ms {
            return Err(EXPIRED);
        }
        let request = client.get(USERINFO).bearer_auth(self.token.as_str());
        let (response, _permit) = management_http_gate()
            .send_if_current(client, request, HttpClass::Auth, || {
                timestamp().is_ok_and(|now| now < self.expires_at_ms)
            })
            .await
            .map_err(|_| FAILED)?;
        if response.status() != 200 {
            return Err(FAILED);
        }
        let body = Zeroizing::new(
            crate::collect_limited(response, 65_536)
                .await
                .map_err(|_| FAILED)?,
        );
        self.identity_from(&body)
    }

    fn identity_from(&self, body: &[u8]) -> Result<Identity<'_>, &'static str> {
        #[derive(Deserialize)]
        struct Claims {
            sub: String,
            preferred_username: Option<serde_json::Value>,
            #[serde(rename = "isPro", alias = "is_pro")]
            pro: Option<serde_json::Value>,
        }
        let claims: Claims = serde_json::from_slice(body).map_err(|_| FAILED)?;
        let subject = Zeroizing::new(claims.sub);
        let observed_at_ms = timestamp()?;
        if !valid(&subject, 255) || observed_at_ms >= self.expires_at_ms {
            return Err(FAILED);
        }
        let profile = self
            .read_profile
            .then(|| {
                let username = claims
                    .preferred_username
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .filter(|s| {
                        valid(s, 64)
                            && !s.contains(self.token.as_str())
                            && !s.starts_with("hf_")
                            && !s.starts_with("api_org_")
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    })
                    .map(str::to_owned);
                let is_pro = claims.pro.and_then(|v| v.as_bool());
                Profile {
                    username,
                    is_pro,
                    observed_at_ms,
                }
            })
            .filter(|p| p.username.is_some() || p.is_pro.is_some());
        Ok(Identity {
            grant: self,
            subject,
            profile,
        })
    }
}

/// Only the opt-in, bounded issuer observations may appear in the owner's
/// successful sign-in receipt. They never identify a slot or grant access.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_pro: Option<bool>,
    observed_at_ms: u64,
}

pub struct Identity<'a> {
    grant: &'a Grant,
    subject: Zeroizing<String>,
    pub profile: Option<Profile>,
}

pub struct Attempt {
    id: String,
    client_id: String,
    code: Zeroizing<String>,
    expires: Instant,
    interval: u64,
    next: Instant,
    polling: bool,
    issued: bool,
    read_profile: bool,
}

/// The network exchange runs outside the lock. A cancelled waiter cannot
/// install the result into another attempt, even with the same client ID.
pub struct Poll {
    id: String,
    client_id: String,
    code: Zeroizing<String>,
    expires: Instant,
    read_profile: bool,
}

pub enum Step {
    Wait(u64),
    Send(Poll),
}

pub struct Reply<T = Grant> {
    id: String,
    outcome: Result<Outcome<T>, &'static str>,
}

enum Outcome<T = Grant> {
    Pending,
    SlowDown(u64),
    ConnectionTimeout,
    Authorized(T),
}

pub(super) fn client(proxy: Option<&str>) -> Result<reqwest::Client, &'static str> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(12));
    if let Some(url) = proxy {
        builder = crate::ProxyConfig::parse(url)
            .map_err(|_| FAILED)?
            .apply(builder);
    }
    builder.build().map_err(|_| FAILED)
}

fn valid(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_graphic())
}

fn timestamp() -> Result<u64, &'static str> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| FAILED)?
        .as_millis()
        .try_into()
        .map_err(|_| FAILED)
}

impl Attempt {
    pub fn valid_client_id(client_id: &str) -> bool {
        valid(client_id, 256)
            && client_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }

    pub async fn begin(
        client_id: String,
        proxy: Option<&str>,
        read_profile: bool,
    ) -> Result<(Self, Challenge), &'static str> {
        Self::begin_with_client(client_id, &client(proxy)?, read_profile).await
    }

    pub async fn begin_with_client(
        client_id: String,
        client: &reqwest::Client,
        read_profile: bool,
    ) -> Result<(Self, Challenge), &'static str> {
        let scope = if read_profile { PROFILE_SCOPE } else { SCOPE };
        let (started, body) =
            Self::challenge(&client_id, client, DEVICE, scope, Default::default()).await?;
        let (mut attempt, challenge) = Self::from_response(client_id, started, &body)?;
        attempt.read_profile = read_profile;
        Ok((attempt, challenge))
    }

    async fn challenge(
        client_id: &str,
        client: &reqwest::Client,
        endpoint: &str,
        scope: &'static str,
        headers: reqwest::header::HeaderMap,
    ) -> Result<(Instant, Zeroizing<Vec<u8>>), &'static str> {
        if !Self::valid_client_id(client_id) {
            return Err("invalid OAuth application ID");
        }
        let started = Instant::now();
        let mut form = vec![("client_id", client_id)];
        if !scope.is_empty() {
            form.push(("scope", scope));
        }
        let request = client
            .post(endpoint)
            .headers(headers)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&form);
        let (response, _permit) = management_http_gate()
            .send(client, request, HttpClass::Auth)
            .await
            .map_err(|_| FAILED)?;
        if !response.status().is_success() {
            return Err(FAILED);
        }
        let body = Zeroizing::new(
            crate::collect_limited(response, 16384)
                .await
                .map_err(|_| FAILED)?,
        );
        Ok((started, body))
    }

    fn from_response(
        client_id: String,
        started: Instant,
        body: &[u8],
    ) -> Result<(Self, Challenge), &'static str> {
        let code: IssuedCode = serde_json::from_slice(body).map_err(|_| FAILED)?;
        if !matches!(
            code.verification_uri.as_str(),
            DEVICE | "https://hf.co/oauth/device" | "https://huggingface.co/device"
        ) {
            return Err(FAILED);
        }
        Self::new(client_id, started, code)
    }

    fn new(
        client_id: String,
        started: Instant,
        code: IssuedCode,
    ) -> Result<(Self, Challenge), &'static str> {
        let device_code = Zeroizing::new(code.device_code);
        let interval = code.interval.unwrap_or(5);
        if !valid(&device_code, 4096)
            || !valid(&code.user_code, 64)
            || code.user_code == *device_code
            || !(1..=3600).contains(&code.expires_in)
            || !(1..code.expires_in).contains(&interval)
        {
            return Err(FAILED);
        }
        let expires = started + Duration::from_secs(code.expires_in);
        let now = Instant::now();
        let next = now + Duration::from_secs(interval);
        if next >= expires {
            return Err(EXPIRED);
        }
        let id = super::attempts::nonce();
        Ok((
            Self {
                id: id.clone(),
                client_id,
                code: device_code,
                expires,
                interval,
                next,
                polling: false,
                issued: false,
                read_profile: false,
            },
            Challenge {
                attempt_id: id,
                user_code: code.user_code,
                verification_uri: code.verification_uri,
                expires_in_seconds: expires.duration_since(now).as_secs(),
                poll_after_seconds: interval,
            },
        ))
    }

    pub fn matches(&self, id: &str) -> bool {
        self.id == id
    }

    pub fn deadline(&self) -> Instant {
        self.expires
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn claim(&mut self, id: &str) -> Result<Step, &'static str> {
        let now = Instant::now();
        if !self.matches(id) || self.issued || now >= self.expires {
            return Err(EXPIRED);
        }
        if self.polling || now < self.next {
            let left = self.next.saturating_duration_since(now);
            return Ok(Step::Wait((left.as_millis() as u64).div_ceil(1000).max(1)));
        }
        self.polling = true;
        Ok(Step::Send(Poll {
            id: self.id.clone(),
            client_id: self.client_id.clone(),
            code: self.code.clone(),
            expires: self.expires,
            read_profile: self.read_profile,
        }))
    }

    pub fn accept(&mut self, reply: Reply) -> Result<Result<Grant, u64>, &'static str> {
        self.accept_typed(reply)
    }

    fn accept_typed<T>(&mut self, reply: Reply<T>) -> Result<Result<T, u64>, &'static str> {
        let now = Instant::now();
        if self.id != reply.id || !self.polling || self.issued || now >= self.expires {
            return Err(EXPIRED);
        }
        self.polling = false;
        self.issued = true;
        match reply.outcome? {
            Outcome::Authorized(grant) => {
                self.code.zeroize();
                return Ok(Ok(grant));
            }
            Outcome::SlowDown(minimum) => self.interval = (self.interval + 5).max(minimum),
            Outcome::ConnectionTimeout => self.interval *= 2,
            Outcome::Pending => {}
        }
        self.next = now + Duration::from_secs(self.interval);
        if self.next >= self.expires {
            return Err(EXPIRED);
        }
        self.issued = false;
        Ok(Err(self.interval))
    }

    pub fn can_commit(&self, id: &str, grant: &Grant) -> bool {
        self.matches(id)
            && self.issued
            && Instant::now() < self.expires
            && timestamp().is_ok_and(|now| now < grant.expires_at_ms)
    }
}

impl Poll {
    pub async fn exchange(self, proxy: Option<&str>) -> Reply {
        match client(proxy) {
            Ok(client) => self.exchange_with_client(&client).await,
            Err(error) => Reply {
                id: self.id,
                outcome: Err(error),
            },
        }
    }

    pub async fn exchange_with_client(self, client: &reqwest::Client) -> Reply {
        let outcome = self
            .request(
                client,
                TOKEN,
                Default::default(),
                |status, body, started| Self::decode(status, body, started, self.read_profile),
            )
            .await;
        Reply {
            id: self.id,
            outcome,
        }
    }

    async fn request<T>(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        headers: reqwest::header::HeaderMap,
        decode: impl FnOnce(u16, &[u8], u64) -> Result<Outcome<T>, &'static str>,
    ) -> Result<Outcome<T>, &'static str> {
        if Instant::now() >= self.expires {
            return Err(EXPIRED);
        }
        let started = timestamp()?;
        let request = client
            .post(endpoint)
            .headers(headers)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[
                ("client_id", self.client_id.as_str()),
                ("device_code", self.code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]);
        let result = management_http_gate()
            .send_if_current(client, request, HttpClass::Auth, || {
                Instant::now() < self.expires
            })
            .await;
        // Back off on connection timeout only. A lost token response is
        // not proof that the provider has not consumed the device code.
        let (response, _permit) = match result {
            Ok(response) => response,
            Err(HttpSendError::Transport {
                phase: HttpTransportPhase::Connect,
                timeout: true,
            }) => return Ok(Outcome::ConnectionTimeout),
            Err(HttpSendError::Stale) => return Err(EXPIRED),
            Err(_) => return Err(FAILED),
        };
        let status = response.status().as_u16();
        let body = Zeroizing::new(
            crate::collect_limited(response, 16384)
                .await
                .map_err(|_| FAILED)?,
        );
        decode(status, &body, started)
    }

    fn decode(
        status: u16,
        body: &[u8],
        started: u64,
        mut read_profile: bool,
    ) -> Result<Outcome, &'static str> {
        #[derive(Deserialize)]
        struct Denial {
            error: String,
        }
        if matches!(status, 400 | 429) {
            let denial: Denial = serde_json::from_slice(body).map_err(|_| FAILED)?;
            return match denial.error.as_str() {
                "authorization_pending" if status == 400 => Ok(Outcome::Pending),
                "slow_down" => Ok(Outcome::SlowDown(0)),
                "access_denied" => Err("device authorization denied"),
                "expired_token" => Err(EXPIRED),
                _ => Err(FAILED),
            };
        }
        if status != 200 {
            return Err(FAILED);
        }
        let issued: Token = serde_json::from_slice(body).map_err(|_| FAILED)?;
        let token = Zeroizing::new(issued.access_token);
        if let Some(scope) = issued.scope {
            let scopes: Vec<_> = scope.split_ascii_whitespace().collect();
            read_profile &= scopes.contains(&"profile");
            if scopes.len() != 2 + usize::from(read_profile)
                || !scopes.contains(&"openid")
                || !scopes.contains(&"inference-api")
            {
                return Err(FAILED);
            }
        }
        if issued.error.is_some()
            || !issued.token_type.eq_ignore_ascii_case("Bearer")
            || !crate::providers::keys::KeyConnector::Huggingface.accepts_grant_token(&token)
            || issued.expires_in <= 30
        {
            return Err(FAILED);
        }
        let ttl = (issued.expires_in - 30).checked_mul(1000).ok_or(FAILED)?;
        Ok(Outcome::Authorized(Grant {
            token,
            read_profile,
            expires_at_ms: started.checked_add(ttl).ok_or(FAILED)?,
        }))
    }
}

#[cfg(test)]
mod tests;
