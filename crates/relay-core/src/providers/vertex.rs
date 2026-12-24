//! Vertex service accounts. Never follow a credential file's token URL or
//! send its signing key to the runtime. Only the issued access token travels.
use super::connectors::{
    AccountConnector, AccountConnectorDescriptor, AccountProviderFamily, AccountSignInFlow,
    GrantCapacity, eligible_pool_grant,
};
use crate::scheduler::refresh::http::{HttpClass, management_http_gate};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

pub const GLOBAL_ROOT: &str = "https://aiplatform.googleapis.com/v1";
pub const TOKEN_ORIGIN: &str = "https://oauth2.googleapis.com";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const INVALID: &str = "invalid Vertex service account";
const FAILED: &str = "Vertex authorization unavailable";
pub const MAX_DOCUMENT_BYTES: usize = 32_768;

#[derive(Clone, Copy)]
pub struct Vertex;

#[derive(Serialize, Deserialize)]
pub struct ServiceAccount {
    #[serde(rename = "type")]
    kind: String,
    project_id: String,
    client_email: String,
    client_id: String,
    private_key_id: String,
    private_key: String,
    token_uri: String,
    universe_domain: Option<String>,
}

impl Drop for ServiceAccount {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredGrant {
    source: String,
    account: ServiceAccount,
    location: String,
    token: AccessToken,
    expires: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct AccessToken(String);

impl Drop for AccessToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl AccountConnector for Vertex {
    type Grant = StoredGrant;

    fn connector_id(self) -> &'static str {
        "google.vertex"
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: AccountProviderFamily::Google,
            oauth_client_kind: None,
            sign_in_flow: AccountSignInFlow::ServiceAccount,
            alternate_flows: Vec::new(),
        }
    }

    fn owns_grant(self, binding: &str, grant: &StoredGrant) -> bool {
        !binding.is_empty() && binding == grant.source && grant.root().is_some()
    }

    fn permits_pool(self, grant: &StoredGrant) -> bool {
        crate::unix_time_ms() < grant.expires && valid_token(&grant.token.0)
    }
}

fn valid_token(value: &str) -> bool {
    super::keys::KeyConnector::Vertex.accepts_grant_token(value)
}

fn label(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value.len() <= 30
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn root(project: &str, location: &str) -> Option<String> {
    if !label(project) || project.len() < 6 || !label(location) {
        return None;
    }
    let base = match location {
        "global" => GLOBAL_ROOT.into(),
        "us" | "eu" => format!("https://aiplatform.{location}.rep.googleapis.com/v1"),
        _ if location.contains('-')
            && location.as_bytes().last().is_some_and(u8::is_ascii_digit) =>
        {
            format!("https://{location}-aiplatform.googleapis.com/v1")
        }
        _ => return None,
    };
    Some(format!(
        "{base}/projects/{project}/locations/{location}/publishers/google"
    ))
}

pub fn is_root(base: &str) -> bool {
    let base = base.strip_suffix('/').unwrap_or(base);
    let Some((_, path)) = base.split_once("/projects/") else {
        return false;
    };
    let Some((project, region)) = path.split_once("/locations/") else {
        return false;
    };
    region
        .strip_suffix("/publishers/google")
        .and_then(|region| root(project, region))
        .is_some_and(|expected| expected == base)
}

/// Model Garden is inventory, not proof of project entitlement. Do not add
/// downloadable checkpoints, embedding models or access-request links as text
/// routes. Ignore every URI in the result, including the Studio links.
pub(crate) fn garden_models(base: &str, payload: &serde_json::Value) -> Option<Vec<String>> {
    let region = base
        .trim_end_matches('/')
        .split_once("/locations/")?
        .1
        .strip_suffix("/publishers/google")?;
    let mut ids = Vec::new();
    for row in payload.get("publisherModels")?.as_array()? {
        let Some(model) = row
            .get("name")?
            .as_str()?
            .strip_prefix("publishers/google/models/")
        else {
            continue;
        };
        if !model.starts_with("gemini-")
            || model.starts_with("gemini-embedding")
            || !crate::is_hosted_bare_model_id(model)
            || row.pointer("/supportedActions/requestAccess").is_some()
            || row
                .pointer("/supportedActions/openGenerationAiStudio/references")
                .and_then(|map| map.get(region))
                .is_none_or(|v| !v.is_object())
        {
            continue;
        }
        ids.push(model.to_owned());
    }
    Some(ids)
}

impl ServiceAccount {
    pub fn location_for(&self, base: &str) -> Option<String> {
        let (_, tail) = base.split_once("/locations/")?;
        let region = tail.strip_suffix("/publishers/google")?;
        (root(&self.project_id, region)? == base).then(|| region.to_owned())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(INVALID);
        }
        let account: Self = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        account.validate()?;
        Ok(account)
    }

    fn validate(&self) -> Result<(), &'static str> {
        let email = self
            .client_email
            .strip_suffix(&format!("@{}.iam.gserviceaccount.com", self.project_id));
        if self.kind != "service_account"
            || self.token_uri != TOKEN
            || self
                .universe_domain
                .as_deref()
                .is_some_and(|v| v != "googleapis.com")
            || email.is_none_or(|value| !label(value))
            || root(&self.project_id, "global").is_none()
            || !(1..=32).contains(&self.client_id.len())
            || !self.client_id.bytes().all(|b| b.is_ascii_digit())
            || !(1..=128).contains(&self.private_key_id.len())
            || !self.private_key_id.bytes().all(|b| b.is_ascii_hexdigit())
            || !self.private_key.starts_with("-----BEGIN PRIVATE KEY-----")
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn assertion(&self, now: u64) -> Result<Zeroizing<String>, &'static str> {
        self.validate()?;
        let key = EncodingKey::from_rsa_pem(self.private_key.as_bytes()).map_err(|_| INVALID)?;
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(self.private_key_id.clone());
        let issued = now / 1000;
        let claims = serde_json::json!({
            "iss": self.client_email, "scope": SCOPE, "aud": TOKEN,
            "iat": issued, "exp": issued + 3600
        });
        jsonwebtoken::encode(&header, &claims, &key)
            .map(Zeroizing::new)
            .map_err(|_| INVALID)
    }

    pub async fn authorize(
        self,
        source: String,
        location: String,
        proxy: Option<&str>,
    ) -> Result<StoredGrant, &'static str> {
        root(&self.project_id, &location).ok_or(INVALID)?;
        let mut builder = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15));
        if let Some(proxy) = proxy {
            builder = crate::ProxyConfig::parse(proxy)
                .map_err(|_| INVALID)?
                .apply(builder);
        }
        let client = builder.build().map_err(|_| FAILED)?;
        self.authorize_with_client(source, location, &client).await
    }

    pub async fn authorize_with_client(
        self,
        source: String,
        location: String,
        client: &reqwest::Client,
    ) -> Result<StoredGrant, &'static str> {
        root(&self.project_id, &location).ok_or(INVALID)?;
        if source.is_empty() || source.len() > 256 {
            return Err(INVALID);
        }
        let started = crate::unix_time_ms();
        let assertion = self.assertion(started)?;
        let request = client.post(TOKEN).form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", assertion.as_str()),
        ]);
        let (response, _permit) = management_http_gate()
            .send(client, request, HttpClass::Auth)
            .await
            .map_err(|_| FAILED)?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                400 | 401 | 403 => "Vertex service account authorization rejected",
                _ => FAILED,
            });
        }
        let bytes = Zeroizing::new(
            crate::collect_limited(response, 16_384)
                .await
                .map_err(|_| FAILED)?,
        );
        self.issued(source, location, &bytes, started)
    }

    fn issued(
        self,
        source: String,
        location: String,
        bytes: &[u8],
        started: u64,
    ) -> Result<StoredGrant, &'static str> {
        #[derive(Deserialize)]
        struct Reply {
            access_token: AccessToken,
            expires_in: u64,
            token_type: String,
            error: Option<String>,
        }
        let reply: Reply = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
        if reply.error.is_some()
            || !reply.token_type.eq_ignore_ascii_case("Bearer")
            || !(120..=3600).contains(&reply.expires_in)
            || !valid_token(&reply.access_token.0)
        {
            return Err(FAILED);
        }
        let expires = started
            .checked_add((reply.expires_in - 30) * 1000)
            .ok_or(FAILED)?;
        Ok(StoredGrant {
            source,
            account: self,
            location,
            token: reply.access_token,
            expires,
        })
    }
}

impl StoredGrant {
    pub fn read(source: &str, base: &str, expires: u64, raw: &str) -> Option<Self> {
        let grant: Self = serde_json::from_str(raw).ok()?;
        grant.account.validate().ok()?;
        (Vertex.owns_grant(source, &grant)
            && grant.expires == expires
            && grant.root()? == base.trim_end_matches('/'))
        .then_some(grant)
    }

    pub fn same_principal(&self, old: &Self) -> bool {
        self.source == old.source && self.same_service(old)
    }

    fn same_service(&self, old: &Self) -> bool {
        self.location == old.location
            && self.account.project_id == old.account.project_id
            && self.account.client_id == old.account.client_id
            && self.account.client_email == old.account.client_email
    }

    pub fn reuse_source(&mut self, old: &Self) -> Result<(), &'static str> {
        if !self.same_service(old) {
            return Err(INVALID);
        }
        self.source.clone_from(&old.source);
        Ok(())
    }

    pub fn claim(&self) -> super::connectors::GrantClaim {
        super::connectors::GrantClaim::principal(self.capacity(), None)
    }

    pub fn capacity(&self) -> GrantCapacity {
        // The token exchange authenticates the signed issuer, not the JSON
        // document's numeric client_id. Neither that field nor a key rotation
        // gives the same regional service a second scheduling slot.
        GrantCapacity::derive(
            Vertex.connector_id(),
            &[
                &self.account.project_id,
                &self.location,
                &self.account.client_email,
            ],
        )
    }

    pub fn root(&self) -> Option<String> {
        root(&self.account.project_id, &self.location)
    }

    pub fn expires_at_ms(&self) -> u64 {
        self.expires
    }

    pub fn info(&self) -> super::access::GrantInfo {
        super::access::GrantInfo::new(self.expires, true, true, false)
    }

    pub fn token(&self, source: &str) -> Option<&str> {
        eligible_pool_grant(Vertex, source, self).then_some(self.token.0.as_str())
    }

    pub fn encode(&self) -> Result<Zeroizing<String>, &'static str> {
        self.token(&self.source).ok_or(INVALID)?;
        serde_json::to_string(self)
            .map(Zeroizing::new)
            .map_err(|_| INVALID)
    }

    pub async fn renew_with_client(self, client: &reqwest::Client) -> Result<Self, &'static str> {
        let Self {
            source,
            location,
            account,
            ..
        } = self;
        account
            .authorize_with_client(source, location, client)
            .await
    }

    pub async fn renew(self, proxy: Option<&str>) -> Result<Self, &'static str> {
        let Self {
            source,
            location,
            account,
            ..
        } = self;
        account.authorize(source, location, proxy).await
    }
}

#[cfg(test)]
mod tests;
