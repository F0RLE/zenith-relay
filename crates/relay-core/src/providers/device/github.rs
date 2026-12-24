//! User-bound GitHub OAuth app, not a Copilot API key. A verified GitHub
//! profile grants neither model access nor permission to share a subscription.
use super::{
    Attempt, Challenge, EXPIRED, FAILED, IssuedCode, Outcome, Reply, Step, client, timestamp, valid,
};
use crate::providers::connectors::{
    AccountConnector, AccountConnectorDescriptor, AccountProviderFamily, AccountSignInFlow,
};
use crate::{
    accounts::SecretBackend,
    scheduler::refresh::http::{
        HttpClass, HttpSendError, HttpTransportPhase, management_http_gate,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Instant;
use zeroize::{Zeroize, Zeroizing};

pub mod copilot;
mod inventory;
pub use inventory::SavedProfile;

const DEVICE: &str = "https://github.com/login/device/code";
const TOKEN: &str = "https://github.com/login/oauth/access_token";
const USER: &str = "https://api.github.com/user";
const RECONNECT: &str = "GitHub sign-in required";
const UNAVAILABLE: &str = "GitHub authorization unavailable";
const MISMATCH: &str = "GitHub account or application changed";
const STORAGE: &str = "GitHub profile storage unavailable";
const SLOT: &str = "personal:github:device:v1";

fn personal_headers() -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static(concat!("ZenithRelay/", env!("CARGO_PKG_VERSION"))),
    );
    headers.insert(
        "x-github-api-version",
        HeaderValue::from_static("2022-11-28"),
    );
    headers
}

#[derive(Clone, Copy)]
pub struct GitHub;

impl AccountConnector for GitHub {
    type Grant = PersonalGrant;

    fn connector_id(self) -> &'static str {
        "github.device"
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: AccountProviderFamily::Github,
            oauth_client_kind: None,
            sign_in_flow: AccountSignInFlow::DeviceAuthorization,
            alternate_flows: Vec::new(),
        }
    }

    fn owns_grant(self, binding: &str, grant: &PersonalGrant) -> bool {
        binding == grant.0.client && grant.0.user.id != 0 && grant.0.tokens.valid()
    }

    fn permits_pool(self, _: &PersonalGrant) -> bool {
        false
    }
}

#[derive(Serialize, Deserialize)]
struct TokenSet {
    access: String,
    expires: u64,
    refresh: String,
    refresh_expires: u64,
}

impl Drop for TokenSet {
    fn drop(&mut self) {
        self.access.zeroize();
        self.refresh.zeroize();
    }
}

impl TokenSet {
    fn valid(&self) -> bool {
        self.access.starts_with("gho_")
            && self.access.len() > 4
            && valid(&self.access, 2048)
            && self.refresh.starts_with("ghr_")
            && self.refresh.len() > 4
            && valid(&self.refresh, 2048)
            && self.expires > 0
            && self.expires < self.refresh_expires
    }

    async fn user(&self, http: &reqwest::Client) -> Result<User, &'static str> {
        let request = http
            .get(USER)
            .headers(personal_headers())
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .bearer_auth(&self.access);
        let (response, _permit) = management_http_gate()
            .send_if_current(http, request, HttpClass::Auth, || {
                crate::unix_time_ms() < self.expires
            })
            .await
            .map_err(|_| UNAVAILABLE)?;
        match response.status().as_u16() {
            200 => {}
            401 => return Err(RECONNECT),
            _ => return Err(UNAVAILABLE),
        }
        let body = Zeroizing::new(
            crate::collect_limited(response, 65_536)
                .await
                .map_err(|_| UNAVAILABLE)?,
        );
        let user: User = serde_json::from_slice(&body).map_err(|_| FAILED)?;
        user.valid().then_some(user).ok_or(FAILED)
    }
}

#[derive(Deserialize, Serialize)]
struct User {
    id: u64,
    login: String,
}

impl User {
    fn valid(&self) -> bool {
        self.id != 0
            && valid(&self.login, 100)
            && self
                .login
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }
}

fn decode(status: u16, body: &[u8], started: u64) -> Result<Outcome<TokenSet>, &'static str> {
    #[derive(Deserialize)]
    struct Payload {
        error: Option<String>,
        interval: Option<u64>,
        token_type: Option<String>,
        scope: Option<String>,
        access_token: Option<String>,
        expires_in: Option<u64>,
        refresh_token: Option<String>,
        refresh_token_expires_in: Option<u64>,
    }
    if !matches!(status, 200 | 400 | 429) {
        return Err(UNAVAILABLE);
    }
    let p: Payload = serde_json::from_slice(body).map_err(|_| FAILED)?;
    if let Some(error) = p.error {
        if p.access_token.is_some() || p.refresh_token.is_some() {
            return Err(FAILED);
        }
        return match error.as_str() {
            "authorization_pending" if status != 429 => Ok(Outcome::Pending),
            "slow_down" if p.interval.unwrap_or(0) <= 900 => {
                Ok(Outcome::SlowDown(p.interval.unwrap_or(0)))
            }
            "expired_token" => Err(EXPIRED),
            "access_denied" => Err("device authorization denied"),
            "bad_refresh_token" => Err(RECONNECT),
            _ => Err(FAILED),
        };
    }
    // offline_access asks for rotation, not repository or private profile access.
    if status != 200
        || !p
            .token_type
            .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
        || !matches!(p.scope.as_deref(), Some("" | "offline_access"))
    {
        return Err(FAILED);
    }
    let deadline = |seconds: Option<u64>| {
        let ttl = seconds?.checked_sub(30)?.checked_mul(1000)?;
        started.checked_add(ttl).filter(|t| *t > started)
    };
    let tokens = TokenSet {
        access: p.access_token.ok_or(FAILED)?,
        expires: deadline(p.expires_in).ok_or(FAILED)?,
        refresh: p.refresh_token.ok_or(FAILED)?,
        refresh_expires: deadline(p.refresh_token_expires_in).ok_or(FAILED)?,
    };
    tokens
        .valid()
        .then_some(Outcome::Authorized(tokens))
        .ok_or(FAILED)
}

pub struct SignIn(Attempt);

impl SignIn {
    pub fn deadline(&self) -> Instant {
        self.0.deadline()
    }

    pub fn active(&self, id: &str) -> bool {
        self.0.matches(id) && Instant::now() < self.0.expires
    }

    pub async fn begin(
        app: String,
        proxy: Option<&str>,
    ) -> Result<(Self, Challenge), &'static str> {
        let (started, body) = Attempt::challenge(
            &app,
            &client(proxy)?,
            DEVICE,
            "offline_access",
            personal_headers(),
        )
        .await?;
        Self::challenge(app, started, &body)
    }

    fn challenge(
        app: String,
        started: Instant,
        body: &[u8],
    ) -> Result<(Self, Challenge), &'static str> {
        let code: IssuedCode = serde_json::from_slice(body).map_err(|_| FAILED)?;
        if code.verification_uri != "https://github.com/login/device"
            || code.expires_in > 900
            || code.device_code.len() != 40
            || code.user_code.len() != 9
            || code.user_code.as_bytes()[4] != b'-'
            || !code
                .user_code
                .bytes()
                .enumerate()
                .all(|(i, c)| i == 4 || c.is_ascii_alphanumeric())
        {
            return Err(FAILED);
        }
        Attempt::new(app, started, code).map(|(a, c)| (Self(a), c))
    }

    pub async fn poll(
        &mut self,
        id: &str,
        proxy: Option<&str>,
    ) -> Result<Result<PersonalGrant, u64>, &'static str> {
        self.poll_with(id, || client(proxy)).await
    }

    async fn poll_with(
        &mut self,
        id: &str,
        transport: impl FnOnce() -> Result<reqwest::Client, &'static str>,
    ) -> Result<Result<PersonalGrant, u64>, &'static str> {
        let poll = match self.0.claim(id)? {
            Step::Wait(seconds) => return Ok(Err(seconds)),
            Step::Send(poll) => poll,
        };
        let http = transport()?;
        let outcome = poll.request(&http, TOKEN, personal_headers(), decode).await;
        let tokens = match self.0.accept_typed(Reply {
            id: poll.id,
            outcome,
        })? {
            Ok(tokens) => tokens,
            Err(seconds) => return Ok(Err(seconds)),
        };
        let user = tokens.user(&http).await?;
        if Instant::now() >= self.0.expires || timestamp()? >= tokens.expires {
            return Err(EXPIRED);
        }
        Ok(Ok(PersonalGrant(
            Slot {
                client: self.0.client_id.clone(),
                user,
                tokens,
                renewing: false,
                proxy_id: None,
                profile_id: Some(crate::providers::attempts::nonce()),
            },
            Vec::new(),
        )))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    client: String,
    user: User,
    tokens: TokenSet,
    renewing: bool,
    proxy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_id: Option<String>,
}

pub struct PersonalGrant(Slot, Vec<Slot>);

/// Never sent to the renderer. Bind interactive approval to the exact
/// credential revision read before sending the device challenge.
#[derive(PartialEq, Eq)]
pub struct Binding {
    digest: Option<[u8; 32]>,
    pub proxy_id: Option<String>,
}

impl Binding {
    pub fn connected(&self) -> bool {
        self.digest.is_some()
    }
}

enum RenewalError {
    NotSent,
    Consumed(&'static str),
}

impl From<&'static str> for RenewalError {
    fn from(error: &'static str) -> Self {
        Self::Consumed(error)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub profile_id: String,
    login: String,
    expires_at_ms: u64,
    sign_in_required: bool,
}

impl Profile {
    pub fn expiry(&self) -> u64 {
        self.expires_at_ms
    }
}

impl PersonalGrant {
    pub fn profile(&self) -> Profile {
        self.0.profile()
    }

    pub fn same_principal(&self, other: &Self) -> bool {
        self.0.user.id == other.0.user.id && self.0.client == other.0.client
    }

    fn binding(&self) -> Result<Binding, &'static str> {
        Ok(Binding {
            digest: Some(Sha256::digest(self.encode()?.as_bytes()).into()),
            proxy_id: self.0.proxy_id.clone(),
        })
    }

    /// The host must durably save the in-progress marker *before* sending.
    /// Do not resubmit the old grant after a crash or ambiguous response.
    fn begin_renewal(&mut self, now: u64) -> Result<bool, &'static str> {
        if self.0.renewing || now >= self.0.tokens.refresh_expires {
            return Err(RECONNECT);
        }
        self.0.renewing = now.saturating_add(60_000) >= self.0.tokens.expires;
        Ok(self.0.renewing)
    }

    async fn renew(self, proxy: Option<&str>) -> Result<Self, RenewalError> {
        self.renew_with(&client(proxy).map_err(|_| RenewalError::NotSent)?)
            .await
    }

    async fn renew_with(self, http: &reqwest::Client) -> Result<Self, RenewalError> {
        if !self.0.renewing || timestamp()? >= self.0.tokens.refresh_expires {
            return Err(RECONNECT.into());
        }
        let request = http
            .post(TOKEN)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[
                ("client_id", self.0.client.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", self.0.tokens.refresh.as_str()),
            ]);
        let started = timestamp()?;
        let (response, _permit) = management_http_gate()
            .send_if_current(http, request, HttpClass::Auth, || {
                crate::unix_time_ms() < self.0.tokens.refresh_expires
            })
            .await
            .map_err(|e| match e {
                HttpSendError::Admission(_)
                | HttpSendError::Transport {
                    phase: HttpTransportPhase::Build | HttpTransportPhase::Connect,
                    ..
                } => RenewalError::NotSent,
                HttpSendError::Stale => RenewalError::Consumed(RECONNECT),
                HttpSendError::Transport { .. } => RenewalError::Consumed(UNAVAILABLE),
            })?;
        let status = response.status().as_u16();
        let body = Zeroizing::new(
            crate::collect_limited(response, 16_384)
                .await
                .map_err(|_| UNAVAILABLE)?,
        );
        let Outcome::Authorized(tokens) = decode(status, &body, started)? else {
            return Err(FAILED.into());
        };
        if tokens.refresh == self.0.tokens.refresh {
            return Err(RECONNECT.into());
        }
        Ok(Self(
            Slot {
                tokens,
                renewing: false,
                ..self.0
            },
            self.1,
        ))
    }

    async fn verify(&mut self, proxy: Option<&str>) -> Result<(), &'static str> {
        if self.0.renewing {
            return Err(RECONNECT);
        }
        let user = self.0.tokens.user(&client(proxy)?).await?;
        if user.id != self.0.user.id {
            return Err(MISMATCH);
        }
        self.0.user = user;
        Ok(())
    }
}

/// One selected GitHub identity per local profile. The owning host
/// serializes mutations. No consumer is given a token or a generic API key.
#[derive(Default)]
pub struct Connection {
    unsaved: Option<(Zeroizing<String>, PersonalGrant)>,
}

impl Connection {
    pub fn binding(store: &impl SecretBackend, app: &str) -> Result<Binding, &'static str> {
        match Self::load(store, app)? {
            Some(grant) => grant.binding(),
            None => Ok(Binding {
                digest: None,
                proxy_id: None,
            }),
        }
    }

    fn load(store: &impl SecretBackend, app: &str) -> Result<Option<PersonalGrant>, &'static str> {
        store
            .load(SLOT)
            .map_err(|_| STORAGE)?
            .map(|raw| PersonalGrant::read(app, &Zeroizing::new(raw)))
            .transpose()
    }

    pub fn profile(
        &self,
        store: &impl SecretBackend,
        app: &str,
    ) -> Result<Option<Profile>, &'static str> {
        Ok(Self::load(store, app)?.map(|g| g.profile()))
    }

    pub fn finish(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        binding: &Binding,
        proxy_id: Option<String>,
        mut grant: PersonalGrant,
    ) -> Result<Profile, &'static str> {
        if Self::binding(store, app)? != *binding
            || (binding.connected() && binding.proxy_id != proxy_id)
            || proxy_id
                .as_deref()
                .is_some_and(|id| !crate::is_ascii_ref(id, 128))
        {
            return Err(MISMATCH);
        }
        grant.0.proxy_id = proxy_id;
        self.connect(store, app, grant)
    }

    fn connect(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        grant: PersonalGrant,
    ) -> Result<Profile, &'static str> {
        self.save_login(store, app, grant, true)
    }

    async fn current(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        exchange: impl AsyncFnOnce(PersonalGrant) -> Result<PersonalGrant, RenewalError>,
    ) -> Result<PersonalGrant, &'static str> {
        self.recover(store)?;
        let mut saved = Self::load(store, app)?.ok_or(RECONNECT)?;
        if !saved.begin_renewal(timestamp()?)? {
            return Ok(saved);
        }
        let marker = saved.encode()?;
        store.save(SLOT, &marker).map_err(|_| STORAGE)?;
        let others = std::mem::take(&mut saved.1);
        let renewed = match exchange(saved).await {
            Ok(mut grant) => {
                let prior = PersonalGrant::read(app, &marker)?;
                if !grant.same_principal(&prior) {
                    return Err(MISMATCH);
                }
                grant.0.profile_id = prior.0.profile_id;
                grant.0.proxy_id = prior.0.proxy_id;
                grant.1 = others;
                grant
            }
            Err(RenewalError::Consumed(error)) => return Err(error),
            Err(RenewalError::NotSent) => {
                let mut prior = PersonalGrant::read(app, &marker)?;
                prior.0.renewing = false;
                self.save_if_current(store, marker, prior)?;
                return Err(UNAVAILABLE);
            }
        };
        self.save_if_current(store, marker, renewed)
    }

    fn save_if_current(
        &mut self,
        store: &impl SecretBackend,
        marker: Zeroizing<String>,
        renewed: PersonalGrant,
    ) -> Result<PersonalGrant, &'static str> {
        self.unsaved = Some((marker, renewed));
        let (marker, renewed) = self.unsaved.as_ref().ok_or(STORAGE)?;
        let current = store.load(SLOT).map_err(|_| STORAGE)?.map(Zeroizing::new);
        if current.as_ref() != Some(marker) {
            self.unsaved = None;
            return Err(MISMATCH);
        }
        store.save(SLOT, &renewed.encode()?).map_err(|_| STORAGE)?;
        Ok(self.unsaved.take().ok_or(STORAGE)?.1)
    }

    pub async fn refresh(
        &mut self,
        store: &impl SecretBackend,
        app: &str,
        proxy: Option<&str>,
    ) -> Result<Profile, &'static str> {
        let mut saved = self
            .current(store, app, async |g| g.renew(proxy).await)
            .await?;
        let before = saved.encode()?;
        let result = saved.verify(proxy).await;
        if store
            .load(SLOT)
            .map_err(|_| STORAGE)?
            .map(Zeroizing::new)
            .as_ref()
            != Some(&before)
        {
            return Err(MISMATCH);
        }
        if matches!(result, Err(MISMATCH | RECONNECT)) {
            saved.0.renewing = true;
        }
        let after = saved.encode()?;
        if after != before {
            store.save(SLOT, &after).map_err(|_| STORAGE)?;
        }
        result?;
        Ok(saved.profile())
    }
}

#[cfg(test)]
mod tests;
