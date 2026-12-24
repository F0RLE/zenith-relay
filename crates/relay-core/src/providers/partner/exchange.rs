use super::super::connectors::GrantCapacity;
use super::*;
use crate::scheduler::refresh::http::{
    HttpClass, HttpSendError, HttpTransportPhase, management_http_gate,
};
use reqwest::{Client, RequestBuilder};
use serde::de::DeserializeOwned;
use zeroize::Zeroize;

pub(super) const CLAUDE_TOKEN: &str = "https://platform.claude.com/v1/oauth/token";

pub(crate) struct Tokens {
    pub(crate) device: Option<kimi::Device>,
    pub(super) access: Zeroizing<String>,
    pub(super) refresh: Option<Zeroizing<String>>,
    pub(super) parent: Option<Parent>,
    pub(super) expires: u64,
    pub(super) id_token: Option<Zeroizing<String>>,
    pub(super) verified_google: Option<Box<google::Identity>>,
    pub(super) retain_google_profile: bool,
    pub(super) claude_code: bool,
}

/// A device grant can mint a child, never serve as its bearer or a refresh token.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Parent {
    token: String,
    expires_at_ms: Option<u64>,
}

impl Drop for Parent {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

impl Parent {
    pub(super) fn matches(&self, provider: Provider) -> bool {
        valid(&self.token, 8192)
            && self.token.len() > 4
            && match provider {
                Provider::Copilot => self.token.starts_with("gho_"),
                Provider::MuseCode => self.token.starts_with("dca:"),
                _ => false,
            }
    }

    pub(super) fn active(&self) -> bool {
        self.expires_at_ms
            .is_none_or(|ms| ms > crate::unix_time_ms())
    }
}

pub(super) async fn response(
    client: &Client,
    request: RequestBuilder,
) -> std::result::Result<(u16, Option<String>, Zeroizing<Vec<u8>>), RenewalError> {
    let (response, _permit) = management_http_gate()
        .send(
            client,
            request.header("accept", "application/json"),
            HttpClass::Auth,
        )
        .await
        .map_err(|error| match error {
            HttpSendError::Admission(_)
            | HttpSendError::Stale
            | HttpSendError::Transport {
                phase: HttpTransportPhase::Build | HttpTransportPhase::Connect,
                ..
            } => RenewalError::NotSent,
            HttpSendError::Transport {
                phase: HttpTransportPhase::Exchange,
                ..
            } => RenewalError::Unconfirmed,
        })?;
    let status = response.status().as_u16();
    let nonce = response
        .headers()
        .get("dpop-nonce")
        .and_then(|h| h.to_str().ok())
        .filter(|s| valid(s, 512))
        .map(str::to_owned);
    let bytes = crate::collect_limited(response, 65536)
        .await
        .map_err(|_| RenewalError::Unconfirmed)?;
    Ok((status, nonce, Zeroizing::new(bytes)))
}

pub(super) async fn send(client: &Client, request: RequestBuilder) -> Result<Zeroizing<Vec<u8>>> {
    let (status, _, bytes) = response(client, request).await.map_err(|_| UNAVAILABLE)?;
    match status {
        200 => Ok(bytes),
        400..=403 => Err(INVALID),
        _ => Err(UNAVAILABLE),
    }
}

pub(super) fn token_status(status: u16, body: &[u8]) -> std::result::Result<(), RenewalError> {
    match status {
        200 => Ok(()),
        401 | 403 => Err(RenewalError::Rejected),
        400 if serde_json::from_slice::<serde_json::Value>(body)
            .is_ok_and(|v| v["error"] == "invalid_grant") =>
        {
            Err(RenewalError::Rejected)
        }
        _ => Err(RenewalError::Unconfirmed),
    }
}

pub(super) async fn read<T: DeserializeOwned>(http: &Client, request: RequestBuilder) -> Result<T> {
    serde_json::from_slice(&send(http, request).await?).map_err(|_| INVALID)
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    token_endpoint: String,
    device_authorization_endpoint: String,
    userinfo_endpoint: Option<String>,
    jwks_uri: Option<String>,
    subject_types_supported: Option<Vec<String>>,
    id_token_signing_alg_values_supported: Option<Vec<String>>,
}

impl Discovery {
    fn supports_account_lookup(&self) -> bool {
        self.userinfo_endpoint.as_deref() == Some(identity::GROK_PROFILE)
            && self.jwks_uri.as_deref() == Some(identity::GROK_KEYS)
            && self
                .subject_types_supported
                .as_deref()
                .is_some_and(|v| v == ["public"])
            && self
                .id_token_signing_alg_values_supported
                .as_ref()
                .is_some_and(|v| v.iter().any(|alg| alg == "ES256"))
            && self.device_authorization_endpoint == "https://auth.x.ai/oauth2/device/code"
            && self.token_endpoint == "https://auth.x.ai/oauth2/token"
    }
}

pub(crate) async fn device_endpoints(app: &Application, http: &Client) -> Result<(String, String)> {
    let p = app.provider;
    Ok(match p {
        Provider::GrokBuild => {
            let metadata: Discovery = read(
                http,
                http.get("https://auth.x.ai/.well-known/openid-configuration")
                    .headers(client::headers(Provider::GrokBuild)),
            )
            .await?;
            let issuer = p.token_origin();
            if metadata.issuer != issuer
                || (app.account_lookup() && !metadata.supports_account_lookup())
                || metadata.token_endpoint == metadata.device_authorization_endpoint
                || [
                    &metadata.device_authorization_endpoint,
                    &metadata.token_endpoint,
                ]
                .iter()
                .any(|value| {
                    url::Url::parse(value).ok().is_none_or(|url| {
                        url.origin().ascii_serialization() != issuer
                            || url.as_str() != value.as_str()
                            || crate::url_has_userinfo(&url)
                            || url.path() == "/"
                            || url.query().is_some()
                            || url.fragment().is_some()
                    })
                })
            {
                return Err(INVALID);
            }
            (
                metadata.device_authorization_endpoint,
                metadata.token_endpoint,
            )
        }
        Provider::Copilot => (
            "https://github.com/login/device/code".into(),
            "https://github.com/login/oauth/access_token".into(),
        ),
        Provider::KimiCom | Provider::KimiAi => (
            format!("{}/api/oauth/device_authorization", p.token_origin()),
            format!("{}/api/oauth/token", p.token_origin()),
        ),
        Provider::MuseCode => (
            "https://auth.meta.com/oidc/device/authorization/".into(),
            "https://auth.meta.com/oidc/device/token/".into(),
        ),
        _ => return Err(DISABLED),
    })
}

#[derive(Deserialize)]
struct Response {
    token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    token_type: Option<String>,
    scope: Option<String>,
    expires_in: Option<u64>,
    expires_at: Option<serde_json::Value>,
    error: Option<serde::de::IgnoredAny>,
    id_token: Option<String>,
}

impl Drop for Response {
    fn drop(&mut self) {
        self.token.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
        self.id_token.zeroize();
    }
}

pub(crate) fn tokens(app: &Application, body: &[u8], start: u64, renewal: bool) -> Result<Tokens> {
    let p = app.provider;
    let mut reply: Response = serde_json::from_slice(body).map_err(|_| INVALID)?;
    if reply.error.is_some()
        || reply
            .token_type
            .as_deref()
            .is_some_and(|t| !t.eq_ignore_ascii_case("bearer"))
        || reply
            .refresh_token
            .as_deref()
            .is_some_and(|r| !valid(r, 8192))
    {
        return Err(INVALID);
    }
    let mut access = Zeroizing::new(
        if p == Provider::Devin {
            reply.token.take()
        } else {
            reply.access_token.take()
        }
        .ok_or(INVALID)?,
    );
    if !valid(&access, 8192)
        || access.starts_with(PREFIX)
        || access.starts_with("dca:") != (p == Provider::MuseCode)
        || (p == Provider::Copilot && !access.starts_with("gho_"))
        || (p != Provider::Copilot && access.starts_with("gho_"))
    {
        return Err(INVALID);
    }
    let scope = reply.scope.as_deref();
    let sign_in = app.access == Access::SignIn;
    if (!sign_in
        && !renewal
        && matches!(p, Provider::GoogleUltra | Provider::Antigravity)
        && scope.is_none())
        || (p == Provider::GrokBuild
            && app.account_lookup()
            && !renewal
            && reply.id_token.is_none())
        || scope.is_some_and(|s| {
            let has = |wanted: &str| s.split([' ', ',']).any(|item| item == wanted);
            match p {
                Provider::Claude => (!sign_in && !has("user:inference")) || !has("user:profile"),
                Provider::GoogleUltra if !sign_in => {
                    !has("https://www.googleapis.com/auth/generative-language.peruserquota")
                }
                Provider::Antigravity if !sign_in => {
                    !has("https://www.googleapis.com/auth/cloud-platform")
                        || (!renewal && !has("https://www.googleapis.com/auth/aicode"))
                }
                Provider::GrokBuild if !sign_in => {
                    !has("api:access")
                        || !has("grok-cli:access")
                        || (app.account_lookup() && (!has("openid") || !has("profile")))
                }
                Provider::Copilot => !has("read:user"),
                _ => false,
            }
        })
    {
        return Err(INVALID);
    }
    // Bound an undated Devin session locally; it cannot be renewed.
    let ttl = match (reply.expires_in, p) {
        (None, Provider::Copilot | Provider::MuseCode) => 600,
        (None, Provider::Devin) => 86_400,
        (Some(ttl @ 31..=31_536_000), _) => ttl,
        _ => return Err(INVALID),
    };
    // A subject-only refresh is not a new signed profile observation. An
    // explicit reduction in scopes must not carry the old display data over.
    let retain_google_profile = p == Provider::GoogleUltra
        && renewal
        && reply.id_token.is_none()
        && scope.is_none_or(|s| {
            let has =
                |short: &str, full: &str| s.split([' ', ',']).any(|v| v == short || v == full);
            has(
                "profile",
                "https://www.googleapis.com/auth/userinfo.profile",
            ) && has("email", "https://www.googleapis.com/auth/userinfo.email")
        });
    // An explicit scope reduction also limits the next refresh. The optional
    // key-creation scope is intentionally absent from renewal_scope().
    let claude_code = p == Provider::Claude
        && matches!(
            app.login_mode,
            LoginMode::ClaudeCode | LoginMode::ClaudeCodeWithKey
        )
        && scope.is_none_or(|granted| {
            app.renewal_scope()
                .split_ascii_whitespace()
                .all(|wanted| granted.split([' ', ',']).any(|item| item == wanted))
        });
    let expires = start.checked_add((ttl - 30) * 1000).ok_or(INVALID)?;
    let parent = if p.secondary() {
        let mut deadline = reply.expires_in.map(|_| expires);
        if let Some(at) = &reply.expires_at {
            let ms = at
                .as_u64()
                .and_then(|v| v.checked_mul(1000))
                .and_then(|v| v.checked_sub(30_000))
                .ok_or(INVALID)?;
            deadline = Some(deadline.map_or(ms, |other| other.min(ms)));
        }
        Some(Parent {
            token: std::mem::take(&mut *access),
            expires_at_ms: deadline,
        })
    } else {
        None
    };
    Ok(Tokens {
        device: None,
        access,
        expires,
        refresh: if p.secondary() {
            None
        } else {
            reply.refresh_token.take().map(Zeroizing::new)
        },
        parent,
        id_token: reply.id_token.take().map(Zeroizing::new),
        verified_google: None,
        retain_google_profile,
        claude_code,
    })
}

pub(super) async fn renew(
    app: &Application,
    http: &Client,
    refresh: &str,
    proof: Option<&str>,
    device: Option<kimi::Device>,
) -> std::result::Result<Tokens, RenewalError> {
    let started = crate::unix_time_ms();
    let form = [("grant_type", "refresh_token"), ("refresh_token", refresh)];
    let request = match app.provider {
        Provider::Claude => http
            .post(CLAUDE_TOKEN)
            .headers(client::headers(Provider::Claude))
            .json(&serde_json::json!({
                "client_id":app.client_id, "grant_type":"refresh_token",
                "refresh_token":refresh, "scope":app.renewal_scope(),
            })),
        Provider::GoogleUltra | Provider::Antigravity => {
            return google::exchange(app, http, &form, proof, None).await;
        }
        Provider::KimiAi | Provider::KimiCom | Provider::GrokBuild => {
            // Discovery has no credentials. Even a lost discovery reply
            // cannot have consumed a rotating token.
            let (_, endpoint) = device_endpoints(app, http)
                .await
                .map_err(|_| RenewalError::NotSent)?;
            let headers = device
                .as_ref()
                .map(kimi::Device::headers)
                .unwrap_or_else(|| client::headers(app.provider));
            http.post(endpoint).headers(headers).form(&[
                form[0],
                form[1],
                ("client_id", &app.client_id),
            ])
        }
        _ => return Err(RenewalError::Rejected),
    };
    let (status, _, body) = response(http, request).await?;
    token_status(status, &body)?;
    let mut renewed = tokens(app, &body, started, true).map_err(|_| RenewalError::Unconfirmed)?;
    renewed.device = device;
    Ok(renewed)
}

#[derive(Deserialize)]
struct Subject {
    uuid: String,
    #[serde(default)]
    email: serde_json::Value,
    #[serde(default)]
    name: serde_json::Value,
    #[serde(default)]
    organization_type: serde_json::Value,
    #[serde(default)]
    rate_limit_tier: serde_json::Value,
}
#[derive(Deserialize)]
struct Claude {
    account: Subject,
    organization: Subject,
}
#[derive(Deserialize)]
struct Devin {
    user_id: String,
    org_id: Option<String>,
    #[serde(default)]
    user_name: serde_json::Value,
}
#[derive(Deserialize)]
struct User {
    id: u64,
    #[serde(default)]
    login: serde_json::Value,
}
#[derive(Deserialize)]
struct Copilot {
    token: String,
    expires_at: u64,
    endpoints: Endpoint,
}
#[derive(Deserialize)]
struct Endpoint {
    api: String,
}
#[derive(Deserialize)]
struct Minted {
    api_key: String,
    base_url: String,
    is_subs_active: bool,
    require_payment: bool,
    expires_in: Option<u64>,
}

async fn child_reply<T: DeserializeOwned>(
    http: &Client,
    request: RequestBuilder,
) -> std::result::Result<T, RenewalError> {
    let (status, _, body) = response(http, request).await?;
    token_status(status, &body)?;
    serde_json::from_slice(&body).map_err(|_| RenewalError::Unconfirmed)
}

/// Both initial consent and renewal recheck identity, entitlement and the
/// exact allowed destination before installing a new execution credential.
pub(super) async fn issue_child(
    app: &Application,
    http: &Client,
    source: &str,
    parent: Parent,
    expected: Option<GrantCapacity>,
) -> std::result::Result<Option<StoredGrant>, RenewalError> {
    use RenewalError::{Rejected, Unconfirmed};
    if !parent.matches(app.provider) || !parent.active() {
        return Err(Rejected);
    }
    let mut facts = profile::Profile::default();
    let now = crate::unix_time_ms();
    let mut copilot_tag = None;
    let (access, expires, owner) = match app.provider {
        Provider::Copilot => {
            let get = |uri| {
                http.get(uri)
                    .headers(client::headers(Provider::Copilot))
                    .bearer_auth(&parent.token)
            };
            let user: User = child_reply(http, get("https://api.github.com/user")).await?;
            let id = user.id.to_string();
            if user.id == 0
                || expected.is_some_and(|owner| {
                    owner != GrantCapacity::derive(app.provider.connector_id(), &[&id])
                })
            {
                return Err(Rejected);
            }
            if app.access == Access::SignIn {
                return Ok(None);
            }
            facts.name = profile::label(&user.login);
            if !parent.active() {
                return Err(Rejected);
            }
            let result: Copilot = child_reply(
                http,
                get("https://api.github.com/copilot_internal/v2/token"),
            )
            .await?;
            let token = Zeroizing::new(result.token);
            copilot_tag = copilot::tag(&result.endpoints.api).ok_or(Rejected)?;
            let expires = result
                .expires_at
                .checked_mul(1000)
                .and_then(|v| v.checked_sub(30_000))
                .filter(|&ms| ms <= now + 86_400_000)
                .ok_or(Unconfirmed)?;
            (token, expires, Some(id))
        }
        Provider::MuseCode => {
            if app.access == Access::SignIn {
                return Ok(None);
            }
            #[derive(Serialize)]
            struct Mint<'a> {
                dca_token: &'a str,
            }
            let result: Minted = child_reply(
                http,
                http.post("https://api.meta.ai/muse-code/key")
                    .headers(client::headers(Provider::MuseCode))
                    .bearer_auth(&parent.token)
                    .json(&Mint {
                        dca_token: &parent.token,
                    }),
            )
            .await?;
            let key = Zeroizing::new(result.api_key);
            if result.require_payment
                || !result.is_subs_active
                || result.base_url.trim_end_matches('/') != super::super::keys::META_API_ROOT
            {
                return Err(Rejected);
            }
            facts.subscription_active = Some(true);
            // A DCA deadline is not a key deadline. Recheck an undated
            // subscription locally after one day instead of extending the DCA.
            let ttl = result.expires_in.unwrap_or(86_400).min(86_400);
            let expires = now + ttl.checked_sub(30).ok_or(Unconfirmed)? * 1000;
            (key, expires, None)
        }
        _ => return Err(Rejected),
    };
    let parts = owner.as_deref().map(|id| [id]);
    let identity = parts.as_ref().map(|ids| ids.as_slice());
    let tokens = Tokens {
        access,
        expires,
        parent: Some(parent),
        refresh: None,
        device: None,
        id_token: None,
        verified_google: None,
        retain_google_profile: false,
        claude_code: false,
    };
    let mut grant = StoredGrant::issue_at(app, source, identity, tokens, None, copilot_tag)
        .map_err(|_| Unconfirmed)?;
    grant.attach_profile(facts.capture(identity));
    Ok(Some(grant))
}

pub(in crate::providers) async fn complete(
    app: &Application,
    http: &Client,
    source: &str,
    mut tokens: Tokens,
    proof: Option<Zeroizing<String>>,
) -> Result<Option<StoredGrant>> {
    if tokens.expires <= crate::unix_time_ms() {
        return Err(EXPIRED);
    }
    let access = tokens.access.as_str();
    let mut facts = profile::Profile::default();
    let identity = match app.provider {
        Provider::Claude => {
            let profile: Claude = read(
                http,
                http.get("https://api.anthropic.com/api/oauth/profile")
                    .headers(client::headers(Provider::Claude))
                    .bearer_auth(access),
            )
            .await?;
            facts.name = profile::label(&profile.account.name);
            facts.email = profile::label(&profile.account.email);
            facts.organization = profile::label(&profile.organization.name);
            facts.organization_type = profile::label(&profile.organization.organization_type);
            facts.rate_limit_tier = profile::label(&profile.organization.rate_limit_tier);
            Some(vec![profile.account.uuid, profile.organization.uuid])
        }
        Provider::Devin => {
            let session = access
                .starts_with("eyJ")
                .then(|| Zeroizing::new(format!("devin-session-token${access}")));
            let bearer = session.as_ref().map_or(access, |s| s.as_str());
            let profile: Devin = read(
                http,
                http.get("https://api.devin.ai/v3/self").bearer_auth(bearer),
            )
            .await?;
            if let Some(session) = session {
                tokens.access = session;
            }
            tokens.refresh = None;
            facts.name = profile::label(&profile.user_name);
            Some(
                std::iter::once(profile.user_id)
                    .chain(profile.org_id)
                    .collect(),
            )
        }
        Provider::GoogleUltra | Provider::Antigravity => {
            let verified = tokens.verified_google.take().ok_or(INVALID)?;
            if app.provider == Provider::GoogleUltra && app.access != Access::SignIn {
                facts.name = profile::label(&verified.name);
                if verified.email_verified == true {
                    facts.email = profile::label(&verified.email);
                }
            }
            let mut identity = vec![verified.sub];
            if app.provider == Provider::Antigravity && app.access != Access::SignIn {
                let project = rpc::load_project(
                    http,
                    access,
                    source,
                    app.login_mode == LoginMode::AntigravityOnboard,
                    &mut facts,
                )
                .await?;
                identity.push(project);
            }
            Some(identity)
        }
        Provider::MuseCode if app.login_mode == LoginMode::MuseDeferred => {
            tokens.expires = PENDING_MUSE_KEY;
            return StoredGrant::issue(app, source, None, tokens, None).map(Some);
        }
        Provider::Copilot | Provider::MuseCode => {
            return issue_child(app, http, source, tokens.parent.ok_or(INVALID)?, None)
                .await
                .map_err(|error| match error {
                    RenewalError::Rejected => INVALID,
                    _ => UNAVAILABLE,
                });
        }
        Provider::KimiAi | Provider::KimiCom | Provider::GrokBuild => {
            if app.account_lookup() {
                Some(vec![identity::subject(app, http, &tokens).await?])
            } else {
                None
            }
        }
    };
    if identity
        .as_ref()
        .is_some_and(|ids| ids.iter().any(|id| !valid(id, 255)))
    {
        return Err(INVALID);
    }
    if app.access == Access::SignIn {
        return Ok(None);
    }
    let parts = identity
        .as_ref()
        .map(|ids| ids.iter().map(String::as_str).collect::<Vec<_>>());
    let mut grant = StoredGrant::issue(app, source, parts.as_deref(), tokens, proof)?;
    // Account lookups are capacity evidence only, not a display profile.
    if !app.account_lookup() {
        grant.attach_profile(facts.capture(parts.as_deref()));
    }
    Ok(Some(grant))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_initial_exchange_requires_aicode_but_renewal_keeps_older_grants() {
        let app = Application {
            provider: Provider::Antigravity,
            client_id: "synthetic-app".into(),
            access: Access::Desktop,
            redirect_uri: None,
            extra_usage_disabled: true,
            verify_account: None,
            login_mode: LoginMode::Standard,
        };
        let body = |scope: &str| {
            serde_json::json!({
                "access_token": "synthetic-token",
                "expires_in": 3600,
                "scope": scope,
            })
            .to_string()
        };
        let cloud = "https://www.googleapis.com/auth/cloud-platform";
        let with_aicode = format!("{cloud} https://www.googleapis.com/auth/aicode");
        assert!(tokens(&app, body(&with_aicode).as_bytes(), 0, false).is_ok());
        assert!(tokens(&app, body(cloud).as_bytes(), 0, false).is_err());
        assert!(tokens(&app, body(cloud).as_bytes(), 0, true).is_ok());
    }
}
