mod branding;
mod diagnostics;
#[cfg(test)]
mod file_tests;
mod public_pricing;
pub(crate) use branding::LOGO_PATH;
pub use branding::{BrandLogo, Branding};
pub use diagnostics::CaptureLimits;
pub use public_pricing::PublicPricing;
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    net::SocketAddr,
    path::{Component, Path},
};
use url::{Host, Url};
use uuid::Uuid;
use zenith_relay_core::bounded_read;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub database: Database,
    #[serde(default)]
    pub branding: Branding,
    pub auth: Option<Auth>,
    pub customer_oidc: Option<crate::identity::OidcSettings>,
    pub customer_federation: Option<crate::identity::CustomerFederationSettings>,
    pub owner_oidc: Option<crate::auth::OwnerOidcSettings>,
    #[serde(default)]
    pub policies: PolicyLinks,
    #[serde(default)]
    pub public_pricing: PublicPricing,
    #[serde(default)]
    pub network: crate::outbound::Network,
    #[serde(default)]
    pub diagnostics: diagnostics::Diagnostics,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLinks {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refunds: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
}

impl PolicyLinks {
    pub fn is_empty(&self) -> bool {
        self.terms.is_none()
            && self.privacy.is_none()
            && self.refunds.is_none()
            && self.support.is_none()
    }

    fn validate(&mut self) -> Result<(), &'static str> {
        for link in [
            &mut self.terms,
            &mut self.privacy,
            &mut self.refunds,
            &mut self.support,
        ]
        .into_iter()
        .flatten()
        {
            let error = "policy links must be public HTTPS URLs without credentials or parameters";
            *link = public_https_url(link).ok_or(error)?;
        }
        Ok(())
    }
}

fn public_https_url(link: &str) -> Option<String> {
    if !link.starts_with("https://")
        || link.len() > 2048
        || link.contains('\\')
        || link.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(link).ok()?;
    if url.domain().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 2048
    {
        return None;
    }
    Some(url.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Auth {
    pub admin_rp_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub bind: SocketAddr,
    pub public_origin: String,
    #[serde(default)]
    pub landing_activity: bool,
    #[serde(default)]
    pub web_api_intake: bool,
    #[serde(default)]
    pub web_model_checks: bool,
    #[serde(default)]
    pub text_websocket_qualification: bool,
    #[serde(default)]
    pub text_websocket_limits: WebSocketLimits,
    #[serde(default = "default_text_drain_seconds")]
    pub text_drain_seconds: u64,
    #[serde(default)]
    pub catalog_refresh_sources: Vec<Uuid>,
}

const fn default_text_drain_seconds() -> u64 {
    180
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebSocketLimits {
    pub per_worker: usize,
    pub per_workspace: usize,
}

impl Default for WebSocketLimits {
    fn default() -> Self {
        Self {
            per_worker: 32,
            per_workspace: 20,
        }
    }
}

impl WebSocketLimits {
    pub(crate) fn validate(self) -> Result<(), &'static str> {
        if !(1..=2048).contains(&self.per_worker)
            || !(1..=self.per_worker).contains(&self.per_workspace)
        {
            return Err("invalid text WebSocket limits");
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    pub max_connections: u32,
    pub connect_timeout_ms: u64,
    pub lock_timeout_ms: u64,
    pub statement_timeout_ms: u64,
}

fn read_limited(path: &Path, limit: u64, _private: bool) -> Option<Zeroizing<String>> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let directory = fs::canonicalize(path.parent()?).ok()?;
    let path = directory.join(path.file_name()?);
    if !path.starts_with(&directory) {
        return None;
    }
    let before = path.symlink_metadata().ok()?;
    if !before.is_file() || before.file_type().is_symlink() || before.len() > limit {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if before.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let file = File::open(&path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if _private && metadata.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    let mut text = Zeroizing::new(String::new());
    bounded_read::read_to_string(file, limit, &mut text).ok()?;
    Some(text)
}

fn checked_text(text: &str) -> Result<&str, &'static str> {
    if text.len() > 65_536 {
        return Err("configuration exceeds 64 KiB");
    }
    Ok(text)
}

impl Config {
    pub fn load() -> Result<Self, &'static str> {
        let path = env::var_os("ZENITH_RELAY_HOSTED_CONFIG").ok_or("configuration path missing")?;
        let text =
            read_limited(Path::new(&path), 65_536, false).ok_or("cannot read configuration")?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let mut c: Self =
            toml::from_str(checked_text(text)?).map_err(|_| "invalid configuration")?;
        if !c.server.bind.ip().is_loopback() || c.server.bind.port() == 0 {
            return Err("bind must be a loopback address with a nonzero port");
        }
        c.server.text_websocket_limits.validate()?;
        if !(5..=3600).contains(&c.server.text_drain_seconds) {
            return Err("text_drain_seconds must be between 5 and 3600");
        }
        let origin = Url::parse(&c.server.public_origin).map_err(|_| "invalid public origin")?;
        let local = match origin.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        let canonical = origin.origin().ascii_serialization();
        if !(origin.scheme() == "https" || local && origin.scheme() == "http")
            || !origin.has_host()
            || (c.server.public_origin != canonical
                && c.server.public_origin.strip_suffix('/') != Some(&canonical))
        {
            return Err("expected an HTTPS origin (HTTP only on loopback)");
        }
        if let Some(auth) = &c.auth
            && origin.domain() != Some(&auth.admin_rp_id)
        {
            return Err("admin RP ID must be the exact public origin domain");
        }
        if c.server.web_api_intake && (origin.scheme() != "https" || c.auth.is_none()) {
            return Err("web API intake requires HTTPS and owner passkeys");
        }
        if c.server.web_model_checks && (!local || origin.scheme() != "https" || c.auth.is_none()) {
            return Err("web model checks require a local HTTPS qualification installation");
        }
        let selected = &c.server.catalog_refresh_sources;
        if !selected.is_empty()
            && (!c.server.web_model_checks
                || selected.len() > 128
                || selected.iter().any(Uuid::is_nil)
                || selected
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != selected.len())
        {
            return Err("catalog refresh requires web model checks and distinct source IDs");
        }
        c.server.public_origin = canonical;
        if let Some(oidc) = &c.customer_oidc {
            oidc.validate(&origin)?;
        }
        if let Some(federation) = &c.customer_federation {
            federation.validate(&origin, c.customer_oidc.as_ref())?;
        }
        if (c.customer_oidc.is_some() || c.customer_federation.is_some()) && c.auth.is_none() {
            return Err("customer qualification requires owner passkeys");
        }
        if let Some(owner) = &c.owner_oidc {
            if c.auth.is_none() || origin.scheme() != "https" {
                return Err("owner identity providers require HTTPS and owner passkeys");
            }
            let customer_clients: Vec<_> = c
                .customer_oidc
                .iter()
                .map(|p| p.client_id.as_str())
                .chain(
                    c.customer_federation
                        .iter()
                        .flat_map(|f| f.clients())
                        .map(|(_, id)| id),
                )
                .collect();
            owner.validate(&customer_clients)?;
        }
        let db = &c.database;
        if !(1..=64).contains(&db.max_connections)
            || !(100..=30_000).contains(&db.connect_timeout_ms)
            || !(100..=60_000).contains(&db.statement_timeout_ms)
            || !(100..=db.statement_timeout_ms).contains(&db.lock_timeout_ms)
        {
            return Err("invalid database limits");
        }
        c.branding.validate()?;
        c.policies.validate()?;
        c.public_pricing.validate()?;
        c.network.outbound_policy.validate()?;
        c.diagnostics.validate()?;
        Ok(c)
    }
}

pub(crate) fn private_credential(variable: &str, web: Option<&Path>) -> Option<Zeroizing<String>> {
    let path = env::var_os(variable)?;
    let path = Path::new(&path);
    let value = read_limited(path, 4096, true)?;
    if let Some(web) = web
        && path
            .canonicalize()
            .ok()?
            .starts_with(web.canonicalize().ok()?)
    {
        return None;
    }
    let text = value.trim_end_matches(['\r', '\n']);
    (text.len() >= 16 && text.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| Zeroizing::new(text.into()))
}

pub fn database_url() -> Result<Zeroizing<String>, &'static str> {
    role_url("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE")
}

pub fn role_url(variable: &str) -> Result<Zeroizing<String>, &'static str> {
    let path = env::var_os(variable).ok_or("database credential file path missing")?;
    let text = read_limited(Path::new(&path), 8192, true)
        .ok_or("cannot read private database credential")?;
    let dsn = text.trim_end_matches(['\r', '\n']);
    validate_database_url(dsn)?;
    Ok(Zeroizing::new(dsn.to_owned()))
}

pub fn validate_database_url(dsn: &str) -> Result<(), &'static str> {
    let url = Url::parse(dsn).map_err(|_| "invalid database credential")?;
    if !matches!(url.scheme(), "postgres" | "postgresql")
        || !url.has_host()
        || url.username().is_empty()
        || url.path().len() <= 1
        || url.path()[1..].contains('/')
        || url.fragment().is_some()
        || dsn.chars().any(char::is_whitespace)
    {
        return Err("expected an explicit PostgreSQL URL");
    }
    let mut mode = None;
    for (key, value) in url.query_pairs() {
        match &*key {
            "sslmode" if mode.is_none() => mode = Some(value),
            "sslrootcert" => (),
            _ => return Err("unsupported database URL option"),
        }
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let local = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !local && mode.as_deref() != Some("verify-full") {
        return Err("remote database connections require sslmode=verify-full");
    }
    Ok(())
}
