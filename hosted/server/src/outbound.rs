//! The qualifier and text worker use the same installation-owned transport policy.
use reqwest::{
    Client, ClientBuilder,
    dns::{Addrs, Name, Resolve, Resolving},
};
use serde::Deserialize;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use url::{Host, Url};
use uuid::Uuid;
use zenith_relay_core::WireApi;
use zenith_relay_core::providers::keys::{
    KEY_ENDPOINTS, KeyConnector, KeyEndpoint, SubscriptionKey,
};
use zenith_relay_core::providers::partner::{Access, Application, Provider};
use zenith_relay_core::providers::{access::Readiness, connectors};
use zenith_relay_worker::public_ipv4;

mod exchange;
pub(crate) mod pressure;
pub(crate) use exchange::Transport;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(default)]
    pub auth: zenith_relay_core::providers::access::AuthSwitches,
    /// Legacy owner attestations accepted for compatibility; plan keys are
    /// enabled by default unless `[network.auth]` excludes them.
    #[serde(default)]
    pub subscription_extra_usage_disabled: Vec<SubscriptionKey>,
    #[serde(default)]
    pub outbound_policy: OutboundPolicy,
    /// Separate opt-in for issuing credentials, never an inference pin.
    pub openrouter_auth_ipv4: Option<Ipv4Addr>,
    pub huggingface_device: Option<DeviceApp>,
    pub vertex_auth_ipv4: Option<Ipv4Addr>,
    #[serde(default)]
    pub partner_oauth: Vec<PartnerApp>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartnerApp {
    pub application: Application,
    #[serde(default)]
    pins: std::collections::HashMap<String, Ipv4Addr>,
}

impl PartnerApp {
    pub(crate) fn registration(&self) -> Application {
        self.application
            .clone()
            .with_pinned_hosts(|host| self.pins.contains_key(host))
    }

    pub(crate) fn client(&self) -> Result<Client, &'static str> {
        let hosts = self.registration().auth_hosts();
        if self.pins.len() != hosts.len() {
            return Err("expected exactly the provider authorization hosts");
        }
        let mut builder = client_builder()
            .https_only(true)
            .dns_resolver(PinnedDns(None));
        for &host in hosts {
            let ip = self
                .pins
                .get(host)
                .copied()
                .filter(|ip| public_ipv4(*ip))
                .ok_or("missing or invalid partner authorization pin")?;
            builder = builder.resolve(host, SocketAddr::from((ip, 443)));
        }
        builder
            .build()
            .map_err(|_| "cannot initialize partner authorization")
    }
}

/// A verification operation has no network address and can never become
/// a supplier. Only a separate `hosted` registration names an API endpoint.
pub(crate) fn partner_target(app: &Application) -> Option<String> {
    use zenith_relay_core::providers::connectors::AccountConnector;
    match app.access {
        Access::SignIn => Some(format!("urn:relay:verify:{}", app.provider.connector_id())),
        Access::Hosted => app.provider.hosted_endpoint(),
        _ => None,
    }
}

pub(crate) fn partner_allows(app: &Application, endpoint: &str) -> bool {
    match app.access {
        Access::Hosted => Provider::for_endpoint(endpoint) == Some(app.provider),
        Access::SignIn => partner_target(app).as_deref() == Some(endpoint),
        _ => false,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceApp {
    pub client_id: String,
    pub ipv4: Ipv4Addr,
    #[serde(default)]
    pub include_profile: bool,
}

impl Network {
    pub(crate) fn subscription_keys(&self) -> Vec<SubscriptionKey> {
        SubscriptionKey::ALL
            .into_iter()
            .filter(|key| !self.auth.excluded(key.connector()))
            .collect()
    }

    pub fn authorization_methods(&self) -> Vec<connectors::AuthorizationMethod> {
        connectors::source_authorizations(|key| {
            if self.auth.excluded(key) {
                return Readiness::Disabled;
            }
            match key {
                KeyConnector::Openrouter if self.openrouter_auth_ipv4.is_some() => Readiness::Ready,
                KeyConnector::Huggingface if self.huggingface_device.is_some() => Readiness::Ready,
                KeyConnector::Vertex if self.vertex_auth_ipv4.is_some() => Readiness::Ready,
                KeyConnector::Partner(p) => match self
                    .partner_oauth
                    .iter()
                    .find(|entry| entry.application.provider == p)
                    .map(|entry| entry.application.access)
                {
                    Some(Access::Hosted) => Readiness::Ready,
                    Some(Access::SignIn) => Readiness::VerificationOnly,
                    Some(Access::Off) => Readiness::Disabled,
                    _ => Readiness::IssuerSettingsRequired,
                },
                _ => Readiness::IssuerSettingsRequired,
            }
        })
    }

    pub(crate) fn configure_auth(&mut self) -> Result<(), &'static str> {
        self.auth.configure(
            Access::Hosted,
            self.partner_oauth.iter_mut().map(|p| &mut p.application),
        )?;
        if self.auth.github.is_some() {
            return Err("personal GitHub sign-in is Desktop only");
        }
        if self.auth.openrouter == Some(false) {
            self.openrouter_auth_ipv4 = None;
        }
        if self.auth.huggingface == Some(false) {
            self.huggingface_device = None;
        }
        if self.auth.vertex == Some(false) {
            self.vertex_auth_ipv4 = None;
        }
        self.validate_auth()
    }

    pub(crate) fn validate_auth(&self) -> Result<(), &'static str> {
        let mut partners = std::collections::HashSet::new();
        for entry in &self.partner_oauth {
            let app = &entry.application;
            if !partners.insert(app.provider) {
                return Err("duplicate partner authorization");
            }
            app.validate(Access::Hosted)?;
            if app.access != Access::Off {
                entry.client()?;
            }
        }
        if self.huggingface_device.as_ref().is_some_and(|app| {
            !public_ipv4(app.ipv4)
                || !zenith_relay_core::providers::device::Attempt::valid_client_id(&app.client_id)
        }) || self.vertex_auth_ipv4.is_some_and(|ip| !public_ipv4(ip))
            || self.openrouter_auth_ipv4.is_some_and(|ip| !public_ipv4(ip))
        {
            return Err("invalid provider authorization pin or application ID");
        }
        Ok(())
    }
}

pub(crate) fn auth_client(domain: &'static str, ip: Ipv4Addr) -> Result<Client, &'static str> {
    if !public_ipv4(ip)
        || !matches!(
            domain,
            "huggingface.co" | "oauth2.googleapis.com" | "openrouter.ai"
        )
    {
        return Err("invalid provider authorization pin");
    }
    https_client(domain, SocketAddr::from((ip, 443)))
        .build()
        .map_err(|_| "cannot initialize provider authorization")
}

pub(crate) fn openrouter_auth_client(ip: Ipv4Addr) -> Result<Client, &'static str> {
    if !public_ipv4(ip) {
        return Err("OpenRouter authorization requires a public IPv4 pin");
    }
    auth_client("openrouter.ai", ip)
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutboundPolicy {
    #[serde(default)]
    text_sources: Vec<TextSource>,
    #[serde(skip)]
    public_pins_only: bool,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) fixture_client: Option<Client>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TextSource {
    source: Uuid,
    endpoint: String,
    ipv4: Ipv4Addr,
    // For Grok OAuth, ipv4 qualifies inference; discovery has a separate origin.
    grok_catalog_ipv4: Option<Ipv4Addr>,
    #[serde(default)]
    worker_egress: bool,
    proxy: Option<ProxyPin>,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ProxyPin {
    host: String,
    port: u16,
    ipv4: Ipv4Addr,
    revision: i64,
    ceiling: Option<u16>,
}

impl ProxyPin {
    fn valid(&self) -> bool {
        public_ipv4(self.ipv4)
            && self.revision > 0
            && self.port != 0
            && self.ceiling.is_none_or(|n| (1..=128).contains(&n))
            && https_endpoint(&format!("https://{}/v1", self.host))
    }
}

impl OutboundPolicy {
    pub(crate) fn worker_targets(&self) -> String {
        self.text_sources
            .iter()
            .filter(|s| s.worker_egress && s.proxy.is_none())
            .map(|s| s.ipv4)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|ip| ip.to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Keep fixture transports unavailable even when a caller supplies the default policy.
    pub(crate) fn for_origin(mut self, origin: &str) -> Result<Self, &'static str> {
        let (_, local) = crate::config::parse_origin(origin)?;
        if !local {
            self.require_public_pins();
        }
        self.validate()?;
        Ok(self)
    }

    pub(crate) fn require_public_pins(&mut self) {
        self.public_pins_only = true;
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        let mut endpoints = std::collections::HashSet::new();
        let mut destinations = std::collections::HashMap::new();
        let mut proxies = std::collections::HashMap::new();
        if self.text_sources.len() > 128
            || self.text_sources.iter().any(|entry| {
                let origin = entry.endpoint.rsplit_once("/v1").map(|(origin, _)| origin);
                let destination = (
                    origin,
                    entry.ipv4,
                    entry.grok_catalog_ipv4,
                    &entry.proxy,
                    entry.worker_egress,
                );
                entry.source.is_nil()
                    || entry.grok_catalog_ipv4.is_some_and(|ip| {
                        !public_ipv4(ip)
                            || entry.proxy.is_some()
                            || Provider::for_endpoint(&entry.endpoint) != Some(Provider::GrokBuild)
                    })
                    || entry.proxy.as_ref().is_some_and(|p| {
                        let settings = (p.ipv4, p.ceiling.unwrap_or(128));
                        !p.valid()
                            || entry.worker_egress
                            || *proxies.entry((&p.host, p.port)).or_insert(settings) != settings
                    })
                    || !endpoints.insert((entry.source, &entry.endpoint))
                    || !public_ipv4(entry.ipv4)
                    || !https_endpoint(&entry.endpoint)
                    || *destinations.entry(entry.source).or_insert(destination) != destination
            })
        {
            return Err("invalid outbound text source policy");
        }
        Ok(())
    }

    pub(crate) fn text_route<'a>(
        &self,
        source: Uuid,
        endpoint: &'a str,
        proxied: bool,
    ) -> Result<TextRoute<'a>, &'static str> {
        let mut proxy = None;
        let mut worker_egress = false;
        let mut grok_catalog_ipv4 = None;
        let direct_ipv4 = if let Some(entry) = self
            .text_sources
            .iter()
            .find(|entry| entry.source == source && entry.endpoint == endpoint)
        {
            if proxied != entry.proxy.is_some() {
                return Err("outbound proxy differs from approval");
            }
            proxy = entry.proxy.clone();
            worker_egress = entry.worker_egress;
            grok_catalog_ipv4 = entry.grok_catalog_ipv4;
            Some(entry.ipv4)
        } else if self.text_sources.iter().any(|entry| entry.source == source) {
            return Err("text source differs from its direct HTTPS approval");
        } else if !self.public_pins_only && local_endpoint(endpoint) {
            None
        } else {
            return Err("text source has no outbound approval");
        };
        Ok(TextRoute {
            source,
            endpoint,
            direct_ipv4,
            grok_catalog_ipv4,
            proxied,
            proxy,
            worker_egress,
            #[cfg(test)]
            fixture_client: self.fixture_client.clone(),
        })
    }

    /// Reuse evidence only for the same transport. A missing pin is valid for
    /// an approved fixture, not a wildcard for a newly configured HTTPS pin.
    pub(crate) fn qualified_text_route<'a>(
        &self,
        source: Uuid,
        endpoint: &'a str,
        proxied: bool,
        qualified_ipv4: Option<Ipv4Addr>,
    ) -> Result<TextRoute<'a>, &'static str> {
        let route = self.text_route(source, endpoint, proxied)?;
        if route.direct_ipv4 != qualified_ipv4 {
            return Err("outbound approval changed since qualification");
        }
        Ok(route)
    }
}

pub(crate) struct TextRoute<'a> {
    source: Uuid,
    endpoint: &'a str,
    direct_ipv4: Option<Ipv4Addr>,
    grok_catalog_ipv4: Option<Ipv4Addr>,
    proxied: bool,
    proxy: Option<ProxyPin>,
    worker_egress: bool,
    #[cfg(test)]
    fixture_client: Option<Client>,
}

impl<'a> TextRoute<'a> {
    fn inference_endpoint(&self) -> &str {
        if self.grok_catalog_ipv4.is_some() {
            zenith_relay_core::providers::keys::XAI_CLI_CHAT_ROOT
        } else {
            self.endpoint
        }
    }

    pub(crate) fn check_credential(&self, key: &str) -> Result<(), &'static str> {
        let grok = Provider::for_endpoint(self.endpoint) == Some(Provider::GrokBuild)
            && zenith_relay_core::providers::partner::reserved_credential(key);
        if grok != self.grok_catalog_ipv4.is_some() {
            return Err("Grok OAuth requires separate catalog and inference approvals");
        }
        Ok(())
    }

    pub(crate) fn source_id(&self) -> Uuid {
        self.source
    }

    pub(crate) fn endpoint(&self) -> &'a str {
        self.endpoint
    }

    pub(crate) fn wire_api(&self) -> WireApi {
        text_wire(self.endpoint)
    }

    pub(crate) fn direct_ipv4(&self) -> Option<Ipv4Addr> {
        self.direct_ipv4
    }

    pub(crate) fn proxy_ipv4(&self) -> Option<Ipv4Addr> {
        self.proxy.as_ref().map(|p| p.ipv4)
    }

    pub(crate) fn client(&self, proxy: Option<&str>) -> Result<Client, &'static str> {
        if self.proxied != proxy.is_some() {
            return Err("qualified proxy unavailable");
        }
        if self.proxy.is_some() {
            return Err("external proxy requires a pinned exchange");
        }
        #[cfg(test)]
        if let Some(client) = &self.fixture_client {
            assert!(!self.proxied && !self.worker_egress && self.direct_ipv4.is_some());
            return Ok(client.clone());
        }
        let builder = if let Some(ip) = self.direct_ipv4 {
            let url =
                Url::parse(self.inference_endpoint()).map_err(|_| "invalid HTTPS destination")?;
            let domain = url.domain().ok_or("invalid HTTPS destination")?;
            https_client(domain, SocketAddr::from((ip, 443)))
        } else {
            let builder = client_builder().dns_resolver(PinnedDns(None));
            if let Some(raw) = proxy {
                let url = Url::parse(raw).map_err(|_| "invalid proxy")?;
                if url.scheme() != "http"
                    || !url.port().is_some_and(|port| port != 0)
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || !loopback_host(url.host())
                {
                    return Err("unqualified proxy");
                }
                zenith_relay_core::ProxyConfig::parse(url.as_str())
                    .map_err(|_| "invalid proxy")?
                    .apply(builder)
            } else {
                builder
            }
        };
        builder.build().map_err(|_| "text transport unavailable")
    }
}

pub(crate) fn text_wire(endpoint: &str) -> WireApi {
    if let Some((_, wire)) = Provider::hosted_route(endpoint) {
        wire
    } else if endpoint.ends_with("/v1/chat/completions") {
        WireApi::ChatCompletions
    } else if endpoint.ends_with("/v1/interactions") || endpoint.ends_with("/v1beta/interactions") {
        WireApi::GeminiInteractions
    } else if endpoint.ends_with("/v1/messages") {
        WireApi::Messages
    } else if endpoint.ends_with("/v1beta") || vertex_endpoint(endpoint) {
        WireApi::Gemini
    } else {
        WireApi::Responses
    }
}

/// Only the static source channel accepts metered credentials. Subscription
/// grants have their own admission, ownership and dispatch boundary.
pub(crate) fn valid_metered_key(key: &[u8]) -> bool {
    zenith_relay_hosted_device::valid_source_provider_key(key)
        && !zenith_relay_core::providers::keys::not_metered_key(key)
}

/// Suggestions for the existing sealed source intake. This does not approve
/// a destination, create a route or replace the operator's network pins.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyRoute {
    pub connector: zenith_relay_core::providers::keys::KeyConnector,
    provider_family: zenith_relay_core::providers::connectors::AccountProviderFamily,
    pub endpoint: String,
    wire_api: WireApi,
}

pub(crate) fn key_connectors() -> Vec<KeyRoute> {
    key_routes(|e| !e.subscription)
}

pub(crate) fn subscription_routes(keys: &[SubscriptionKey]) -> Vec<KeyRoute> {
    key_routes(|e| e.subscription && keys.iter().any(|k| k.connector() == e.connector))
}

fn key_routes(include: impl Fn(&KeyEndpoint) -> bool) -> Vec<KeyRoute> {
    let mut result = Vec::new();
    for entry in KEY_ENDPOINTS.iter().filter(|e| include(e)) {
        for &wire in entry.upstream {
            let Some(endpoint) = entry.hosted_endpoint(wire) else {
                continue;
            };
            if https_endpoint(&endpoint) && text_wire(&endpoint) == wire {
                result.push(KeyRoute {
                    connector: entry.connector,
                    provider_family: entry.provider_family,
                    endpoint,
                    wire_api: wire,
                });
            }
        }
    }
    result
}

fn client_builder() -> ClientBuilder {
    Client::builder()
        .no_proxy()
        .http1_only()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
}

fn https_client(domain: &str, address: SocketAddr) -> ClientBuilder {
    client_builder()
        .https_only(true)
        .dns_resolver(PinnedDns(Some((domain.to_owned(), address))))
}

/// An unknown hostname never falls back to the OS resolver.
struct PinnedDns(Option<(String, SocketAddr)>);

impl Resolve for PinnedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let approved = self
            .0
            .as_ref()
            .filter(|(domain, _)| domain == name.as_str())
            .map(|(_, address)| *address);
        Box::pin(async move {
            let address = approved.ok_or_else(|| io::Error::other("unapproved DNS destination"))?;
            Ok(Box::new(std::iter::once(address)) as Addrs)
        })
    }
}

pub(crate) fn vertex_endpoint(raw: &str) -> bool {
    raw.ends_with("/publishers/google") && zenith_relay_core::providers::vertex::is_root(raw)
}

fn canonical_endpoint(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    // A registered nested API root is not permission for arbitrary prefixes
    // on a custom source or for sibling protocols on the same domain.
    (raw.len() <= 256
        && (url.as_str() == raw
            || (Provider::hosted_route(raw) == Some((Provider::Copilot, WireApi::Responses))
                && url.as_str().strip_suffix('/') == Some(raw)))
        && !zenith_relay_core::url_has_userinfo(&url)
        && url.query().is_none()
        && url.fragment().is_none()
        && (matches!(
            url.path(),
            "/v1"
                | "/v1/chat/completions"
                | "/v1/messages"
                | "/v1beta"
                | "/v1/interactions"
                | "/v1beta/interactions"
        ) || vertex_endpoint(raw)
            || Provider::for_endpoint(raw).is_some()
            || KeyEndpoint::hosted_routes(raw, text_wire(raw))
                .next()
                .is_some()))
    .then_some(url)
}

fn loopback_host(host: Option<Host<&str>>) -> bool {
    match host {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

fn local_endpoint(raw: &str) -> bool {
    canonical_endpoint(raw).is_some_and(|u| {
        u.scheme() == "http" && u.port().is_some_and(|port| port != 0) && loopback_host(u.host())
    })
}

pub(crate) fn valid_text_endpoint(raw: &str) -> bool {
    https_endpoint(raw) || local_endpoint(raw)
}

fn https_endpoint(raw: &str) -> bool {
    canonical_endpoint(raw).is_some_and(|u| {
        u.scheme() == "https"
            && u.port().is_none()
            && u.domain().is_some_and(|domain| {
                domain.contains('.')
                    && domain.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && label.as_bytes()[0].is_ascii_alphanumeric()
                            && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
            })
    })
}

#[cfg(test)]
mod tests;
