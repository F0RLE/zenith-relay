mod branding;
mod diagnostics;
#[cfg(test)]
mod file_tests;
mod limits;
mod public_pricing;
mod referral_payouts;
pub(crate) use branding::LOGO_PATH;
pub use branding::{BrandLogo, Branding};
pub use diagnostics::CaptureLimits;
pub use limits::TextRequestLimits;
pub use public_pricing::PublicPricing;
pub(crate) use public_pricing::ReferenceBand;
pub(crate) use referral_payouts::{PayoutMethods, valid_method_code, valid_wallet_text};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    net::SocketAddr,
    path::{Component, Path},
};
use url::{Host, Url};
use uuid::Uuid;
use zenith_relay_core::{bounded_read, regular_file};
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
    #[serde(default)]
    pub(crate) referral_payouts: PayoutMethods,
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
    // Only the names go in public/config. The reader requests one text at a time.
    #[serde(default, skip_serializing)]
    pub(crate) documents: BTreeMap<String, String>,
}

impl PolicyLinks {
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty() && self.links_empty()
    }

    pub(crate) fn links_empty(&self) -> bool {
        self.terms.is_none()
            && self.privacy.is_none()
            && self.refunds.is_none()
            && self.support.is_none()
    }

    fn validate(&mut self) -> Result<(), &'static str> {
        for (kind, text) in &self.documents {
            if !matches!(kind.as_str(), "terms" | "privacy" | "refunds")
                || text.trim().is_empty()
                || text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err("invalid public policy document");
            }
        }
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
    pub account_supply_port: Option<u16>,
    #[serde(default)]
    pub landing_activity: bool,
    #[serde(default)]
    pub web_api_intake: bool,
    #[serde(default, alias = "web_model_checks")]
    pub source_catalog_refresh: bool,
    #[serde(default)]
    pub source_balance_refresh: bool,
    #[serde(default)]
    pub text_websocket_qualification: bool,
    #[serde(default)]
    pub text_websocket_limits: WebSocketLimits,
    #[serde(default, alias = "limits")]
    pub text_request_limits: TextRequestLimits,
    #[serde(default = "default_text_drain_seconds")]
    pub text_drain_seconds: u64,
    #[serde(default)]
    pub catalog_refresh_sources: Vec<Uuid>,
}

const fn default_text_drain_seconds() -> u64 {
    180
}

#[derive(Clone, Copy, Deserialize)]
#[serde(from = "SocketOverrides")]
pub struct WebSocketLimits {
    pub per_worker: usize,
    pub per_workspace: usize,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SocketOverrides {
    per_worker: Option<usize>,
    per_workspace: Option<usize>,
}

impl From<SocketOverrides> for WebSocketLimits {
    fn from(overrides: SocketOverrides) -> Self {
        let per_worker = overrides.per_worker.unwrap_or(Self::MAX);
        Self {
            per_worker,
            per_workspace: overrides.per_workspace.unwrap_or(per_worker),
        }
    }
}

impl Default for WebSocketLimits {
    fn default() -> Self {
        SocketOverrides::default().into()
    }
}

impl WebSocketLimits {
    pub(crate) const MAX: usize = 2048;

    pub(crate) fn validate(self) -> Result<(), &'static str> {
        if !(1..=Self::MAX).contains(&self.per_worker)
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
    #[serde(default = "default_connections")]
    pub max_connections: u32,
    pub connect_timeout_ms: u64,
    pub lock_timeout_ms: u64,
    pub statement_timeout_ms: u64,
}

fn default_connections() -> u32 {
    // This pool is per service, not the entire PostgreSQL connection budget.
    std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8) as u32)
}

fn read_limited(path: &Path, limit: u64, private: bool) -> Option<Zeroizing<String>> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let directory = fs::canonicalize(path.parent()?).ok()?;
    let path = directory.join(path.file_name()?);
    if !path.starts_with(&directory) {
        return None;
    }
    let (file, metadata) = regular_file::open(&path, limit).ok()?;
    if private && !crate::file_mode::owner_only(&metadata) {
        return None;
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
        Self::parse(&Self::source()?)
    }

    pub(crate) fn source() -> Result<Zeroizing<String>, &'static str> {
        let path = env::var_os("ZENITH_RELAY_HOSTED_CONFIG").ok_or("configuration path missing")?;
        read_limited(Path::new(&path), 65_536, false).ok_or("cannot read configuration")
    }

    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let mut c: Self =
            toml::from_str(checked_text(text)?).map_err(|_| "invalid configuration")?;
        if !c.server.bind.ip().is_loopback() || c.server.bind.port() == 0 {
            return Err("bind must be a loopback address with a nonzero port");
        }
        c.server.text_websocket_limits.validate()?;
        c.server.text_request_limits.validate()?;
        if !(5..=3600).contains(&c.server.text_drain_seconds) {
            return Err("text_drain_seconds must be between 5 and 3600");
        }
        let (origin, local) = parse_origin(&c.server.public_origin)?;
        let canonical = origin.origin().ascii_serialization();
        if let Some(auth) = &c.auth
            && origin.domain() != Some(&auth.admin_rp_id)
        {
            return Err("admin RP ID must be the exact public origin domain");
        }
        if let Some(port) = c.server.account_supply_port
            && (local
                || c.auth.is_none()
                || !origin.domain().is_some_and(|name| {
                    name.contains('.') && !name.ends_with('.') && !name.ends_with(".localhost")
                })
                || port < 1024
                || port == c.server.bind.port())
        {
            return Err(
                "server account supply requires a dedicated port, HTTPS domain and owner passkeys",
            );
        }
        if c.server.web_api_intake && (origin.scheme() != "https" || c.auth.is_none()) {
            return Err("web API intake requires HTTPS and owner passkeys");
        }
        if c.server.source_catalog_refresh && (origin.scheme() != "https" || c.auth.is_none()) {
            return Err("source catalog refresh requires HTTPS and owner passkeys");
        }
        if c.server.source_balance_refresh && !c.server.source_catalog_refresh {
            return Err("source balance refresh requires catalog refresh");
        }
        let selected = &c.server.catalog_refresh_sources;
        if !selected.is_empty()
            && (!c.server.source_catalog_refresh
                || selected.len() > 128
                || selected.iter().any(Uuid::is_nil)
                || selected
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != selected.len())
        {
            return Err(
                "catalog refresh source selection requires discovery and distinct source IDs",
            );
        }
        c.server.public_origin = canonical;
        if let Some(oidc) = &c.customer_oidc {
            oidc.validate(&origin)?;
        }
        if let Some(federation) = &c.customer_federation {
            federation.validate(&origin, c.customer_oidc.as_ref())?;
        }
        if (c.customer_oidc.is_some() || c.customer_federation.is_some()) && c.auth.is_none() {
            return Err("customer sign-in requires owner passkeys");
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
        if !local {
            c.network.outbound_policy.require_public_pins();
        }
        c.network.outbound_policy.validate()?;
        c.network.configure_auth()?;
        c.diagnostics.validate()?;
        Ok(c)
    }
}

pub(crate) fn parse_origin(raw: &str) -> Result<(Url, bool), &'static str> {
    let origin = Url::parse(raw).map_err(|_| "invalid public origin")?;
    let local = match origin.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    let canonical = origin.origin().ascii_serialization();
    if !(origin.scheme() == "https" || local && origin.scheme() == "http")
        || !origin.has_host()
        || (raw != canonical && raw.strip_suffix('/') != Some(&canonical))
    {
        return Err("expected an HTTPS origin (HTTP only on loopback)");
    }
    Ok((origin, local))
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
