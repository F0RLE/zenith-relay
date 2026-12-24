use super::{AUTH_TIMEOUT, Ingress, account_dispatch};
use crate::{
    outbound::{OutboundPolicy, TextRoute, Transport},
    vault::{SourceReadError, Vault},
};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use uuid::Uuid;
use zenith_relay_core::{ProtocolFeature, ProviderSource, WireApi};

/// Bound to one claimed inventory check. Missing means native, including
/// on installations upgraded from before converted routes were supported.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Conversion {
    pub client_wire: WireApi,
    #[serde(default)]
    pub features: std::collections::BTreeSet<ProtocolFeature>,
}

/// Native Ultra tools and server storage are opt-in probe contracts, not
/// properties of every Interactions model or of a converted route.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Interaction {
    pub store: bool,
    pub features: std::collections::BTreeSet<ProtocolFeature>,
}

impl Interaction {
    pub(crate) fn valid(&self, endpoint: &str) -> bool {
        use ProtocolFeature::{FunctionTools, ToolChoice};
        use zenith_relay_core::providers::partner::Provider;
        Provider::hosted_route(endpoint)
            == Some((Provider::GoogleUltra, WireApi::GeminiInteractions))
            && (self.store || self.features.contains(&FunctionTools))
            && self
                .features
                .iter()
                .all(|f| matches!(f, FunctionTools | ToolChoice))
            && (!self.features.contains(&ToolChoice) || self.features.contains(&FunctionTools))
    }
}

impl Conversion {
    pub(super) fn upstream(&self, endpoint: &str) -> Option<WireApi> {
        zenith_relay_core::gateway::hosted::hosted_conversion_wire(endpoint, self.client_wire)
    }

    pub(crate) fn valid(&self, endpoint: &str) -> bool {
        use ProtocolFeature::{FunctionTools, ToolChoice};
        self.upstream(endpoint).is_some()
            && self
                .features
                .iter()
                .all(|f| matches!(f, FunctionTools | ToolChoice))
            && (!self.features.contains(&ToolChoice) || self.features.contains(&FunctionTools))
    }
}

#[derive(Deserialize)]
pub(crate) struct SourceBinding {
    pub(super) source: Uuid,
    endpoint: String,
    #[serde(default)]
    pub(super) source_grant: bool,
    pub(super) plan_connector: Option<zenith_relay_core::providers::keys::SubscriptionKey>,
    #[serde(default)]
    pub(crate) message_features: std::collections::BTreeSet<ProtocolFeature>,
    #[serde(default)]
    pub(super) message_stream_features: std::collections::BTreeSet<ProtocolFeature>,
    pub(crate) conversion: Option<Conversion>,
    pub(crate) interaction: Option<Interaction>,
    provider_revision: i64,
    proxy_revision: i64,
    uses_proxy: bool,
    pub(super) direct_ipv4: Option<Ipv4Addr>,
}

impl SourceBinding {
    pub(super) fn authorization_revision(&self) -> Option<u64> {
        u64::try_from(self.provider_revision)
            .ok()
            .filter(|v| *v > 0)
    }

    pub(super) fn load_profile(
        &self,
    ) -> Option<zenith_relay_core::providers::client_profile::BehaviorProfile> {
        use zenith_relay_core::providers::{client_profile::BehaviorProfile, partner::Provider};
        if !self.source_grant || self.plan_connector.is_some() {
            return None;
        }
        Provider::for_endpoint(&self.endpoint).map(BehaviorProfile::for_partner)
    }

    pub(super) async fn reject_muse(
        &self,
        vault: &Vault,
        child: zenith_relay_core::providers::partner::MuseRejection,
    ) -> Result<(), crate::vault::Error> {
        vault
            .reject_muse(self.source, &self.endpoint, self.provider_revision, child)
            .await
    }

    pub(super) fn supports_messages(
        &self,
        required: &std::collections::BTreeSet<ProtocolFeature>,
    ) -> bool {
        self.conversion.is_none()
            && super::direct_claude(&self.endpoint)
            && required.is_subset(&self.message_features)
    }

    pub(super) fn supports_conversion(
        &self,
        client: WireApi,
        required: &std::collections::BTreeSet<ProtocolFeature>,
    ) -> bool {
        self.source_grant
            && self.plan_connector.is_none()
            && !self.uses_proxy
            && self.message_features.is_empty()
            && self.interaction.is_none()
            && self.conversion.as_ref().is_some_and(|c| {
                c.client_wire == client
                    && c.valid(&self.endpoint)
                    && required.is_subset(&c.features)
            })
    }

    pub(super) fn supports_interaction(
        &self,
        store: bool,
        required: &std::collections::BTreeSet<ProtocolFeature>,
    ) -> bool {
        self.source_grant
            && self.plan_connector.is_none()
            && !self.uses_proxy
            && self.message_features.is_empty()
            && self.conversion.is_none()
            && self.interaction.as_ref().is_some_and(|i| {
                i.store == store && i.valid(&self.endpoint) && required.is_subset(&i.features)
            })
    }

    pub(super) fn conversion_wire(&self) -> Option<WireApi> {
        self.conversion.as_ref()?.upstream(&self.endpoint)
    }

    pub(super) fn matches_conversion(
        &self,
        target: &zenith_relay_core::gateway::hosted::HostedConversionTarget,
    ) -> bool {
        self.authorization_revision().is_some_and(|revision| {
            target.matches(&self.source.to_string(), revision, &self.endpoint)
        })
    }

    pub(super) fn enabled(&self, vault: &Vault) -> bool {
        if let Some(plan) = self.plan_connector {
            return self.source_grant
                && !self.uses_proxy
                && vault.plan_enabled(plan, &self.endpoint);
        }
        !self.source_grant || vault.source_grant_enabled(&self.endpoint)
    }

    fn server_credential(
        &self,
        link: &crate::account_link::Link,
    ) -> Result<zeroize::Zeroizing<String>, &'static str> {
        if self.endpoint != link.endpoint
            || self.source.is_nil()
            || self.provider_revision != 1
            || self.uses_proxy
            || self.proxy_revision != 0
            || self.direct_ipv4.is_some()
        {
            return Err("server account binding differs from installation");
        }
        Ok(account_dispatch::credential(&link.key, self.source))
    }

    pub(super) async fn image_pool(
        origin: &Ingress,
        source: Uuid,
        endpoint: &str,
    ) -> Option<(reqwest::Client, zeroize::Zeroizing<String>)> {
        let binding = SourceBinding {
            source,
            endpoint: endpoint.into(),
            provider_revision: 1,
            proxy_revision: 0,
            uses_proxy: false,
            direct_ipv4: None,
            source_grant: false,
            plan_connector: None,
            message_features: Default::default(),
            message_stream_features: Default::default(),
            conversion: None,
            interaction: None,
        };
        if let Some(link) = &origin.account_link {
            return Some((link.client.clone(), binding.server_credential(link).ok()?));
        }
        if !cfg!(feature = "local-account-workspace")
            || !super::local_origin(&origin.store.origin)
            || !endpoint.starts_with("http://127.0.0.1:")
            || source.is_nil()
        {
            return None;
        }
        let route = binding
            .qualify(&origin.outbound_policy, WireApi::Responses)
            .ok()?;
        let secrets = origin
            .vault
            .read_source(source, endpoint, 1, None)
            .await
            .ok()?;
        let key = std::str::from_utf8(&secrets.provider).ok()?;
        if secrets.proxy.is_some() || !key.starts_with(account_dispatch::SECRET) {
            return None;
        }
        let client = route.outbound().transport(None, None, None).ok()?.client;
        Some((client, zeroize::Zeroizing::new(key.to_owned())))
    }

    /// Server accounts use a dedicated authenticated channel, never a
    /// provider URL, vault slot, configurable proxy or remote egress worker.
    pub(super) fn account_runtime(
        &self,
        link: &crate::account_link::Link,
        model: &str,
        attempt: Uuid,
        body: &[u8],
    ) -> Result<zenith_relay_core::gateway::hosted::HostedTextRuntime, &'static str> {
        let secret = self.server_credential(link)?;
        let proof = account_dispatch::sign(&secret, self.source, attempt, body)
            .ok_or("invalid account dispatch")?;
        let source = ProviderSource {
            id: self.source.to_string(),
            name: model.into(),
            base_url: link.endpoint.clone(),
            api_key: proof,
            wire_api: WireApi::Responses,
            models: vec![model.into()],
            proxy_url: None,
        };
        zenith_relay_core::gateway::hosted::HostedTextRuntime::new(source, link.client.clone())
            .map_err(|_| "invalid server account route")
    }

    fn revisions(&self) -> SourceRevisions {
        SourceRevisions::from_record(self.provider_revision, self.proxy_revision, self.uses_proxy)
    }

    pub(crate) fn for_check(
        &self,
        policy: &OutboundPolicy,
    ) -> Result<SourceRoute<'_>, &'static str> {
        SourceRoute::for_check(policy, self.source, &self.endpoint, self.revisions())
    }

    pub(crate) fn verified(
        &self,
        policy: &OutboundPolicy,
    ) -> Result<SourceRoute<'_>, &'static str> {
        SourceRoute::verify(
            policy,
            self.source,
            &self.endpoint,
            self.revisions(),
            self.direct_ipv4,
        )
    }

    pub(super) fn qualify(
        &self,
        policy: &OutboundPolicy,
        expected_wire: WireApi,
    ) -> Result<SourceRoute<'_>, &'static str> {
        let route = self.verified(policy)?;
        if route.outbound().wire_api() != expected_wire {
            return Err("qualified source protocol differs from request");
        }
        Ok(route)
    }

    pub(super) async fn prepare(
        &self,
        s: &Ingress,
        expected_wire: WireApi,
        model: &str,
    ) -> Option<(ProviderSource, Transport)> {
        let route = self.qualify(&s.outbound_policy, expected_wire).ok()?;
        let (supplier, mut transport) =
            tokio::time::timeout(AUTH_TIMEOUT, route.load(&s.vault, Some(model)))
                .await
                .ok()?
                .ok()?;
        transport.for_execution(s.workers.pool.clone(), s.store.proxies.clone());
        Some((supplier, transport))
    }
}

pub(crate) struct SourceRevisions {
    provider: i64,
    proxy: Option<i64>,
}

impl SourceRevisions {
    pub(super) fn new(provider: i64, proxy: Option<i64>) -> Self {
        Self { provider, proxy }
    }

    pub(crate) fn from_profile(provider: i64, proxy: i64, proxied: bool) -> Option<Self> {
        (provider > 0 && proxy >= 0 && (!proxied || proxy > 0))
            .then(|| Self::from_record(provider, proxy, proxied))
    }

    fn from_record(provider: i64, proxy: i64, proxied: bool) -> Self {
        Self::new(provider, proxied.then_some(proxy))
    }
}

/// Keep the outbound approval and credential revisions together until use.
pub(crate) struct SourceRoute<'a> {
    outbound: TextRoute<'a>,
    revisions: SourceRevisions,
}

/// Per-ingress only: the immutable outbound policy owns the complete DNS
/// approval (including any distinct catalog pin). No proxy or bearer here.
pub(super) struct DirectTransport {
    endpoint: String,
    pin: Ipv4Addr,
    transport: Transport,
}

impl Ingress {
    fn direct_transport(
        &self,
        route: &TextRoute<'_>,
        pin: Ipv4Addr,
    ) -> Result<Transport, &'static str> {
        let id = route.source_id();
        let endpoint = route.endpoint();
        let matches = |saved: &&DirectTransport| saved.endpoint == endpoint && saved.pin == pin;
        let lock = || self.transports.lock().map_err(|_| "transport unavailable");
        if let Some(saved) = lock()?.get(&id).filter(matches) {
            return Ok(saved.transport.clone());
        }
        // Build clients outside the shared lock. A racing first request may
        // have populated this exact route while the client was being built.
        let transport = route.transport(None, None, None)?;
        let mut cache = lock()?;
        if let Some(saved) = cache.get(&id).filter(matches) {
            return Ok(saved.transport.clone());
        }
        if cache.len() >= 128
            && !cache.contains_key(&id)
            && let Some(old) = cache.keys().next().copied()
        {
            cache.remove(&old);
        }
        cache.insert(
            id,
            DirectTransport {
                endpoint: endpoint.to_owned(),
                pin,
                transport: transport.clone(),
            },
        );
        Ok(transport)
    }
}

impl<'a> SourceRoute<'a> {
    pub(crate) fn for_check(
        policy: &OutboundPolicy,
        source_id: Uuid,
        endpoint: &'a str,
        revisions: SourceRevisions,
    ) -> Result<Self, &'static str> {
        let outbound = policy.text_route(source_id, endpoint, revisions.proxy.is_some())?;
        Ok(Self {
            outbound,
            revisions,
        })
    }

    pub(super) fn verify(
        policy: &OutboundPolicy,
        source_id: Uuid,
        endpoint: &'a str,
        revisions: SourceRevisions,
        direct_ipv4: Option<Ipv4Addr>,
    ) -> Result<Self, &'static str> {
        let outbound = policy.qualified_text_route(
            source_id,
            endpoint,
            revisions.proxy.is_some(),
            direct_ipv4,
        )?;
        Ok(Self {
            outbound,
            revisions,
        })
    }

    pub(crate) fn outbound(&self) -> &TextRoute<'a> {
        &self.outbound
    }

    pub(crate) async fn load(
        &self,
        vault: &Vault,
        model: Option<&str>,
    ) -> Result<(ProviderSource, Transport), &'static str> {
        self.load_for_send(vault, model, None).await
    }

    pub(crate) async fn load_for_send(
        &self,
        vault: &Vault,
        model: Option<&str>,
        send: Option<(Uuid, &[u8])>,
    ) -> Result<(ProviderSource, Transport), &'static str> {
        self.load_bound(vault, model, send, None).await
    }

    pub(super) async fn load_bound(
        &self,
        vault: &Vault,
        model: Option<&str>,
        send: Option<(Uuid, &[u8])>,
        ingress: Option<&Ingress>,
    ) -> Result<(ProviderSource, Transport), &'static str> {
        let route = &self.outbound;
        let id = route.source_id();
        let endpoint = route.endpoint();
        let secrets = vault
            .read_source(id, endpoint, self.revisions.provider, self.revisions.proxy)
            .await
            .map_err(|err| match err {
                SourceReadError::SavedRoute => "source differs from the saved route",
                SourceReadError::Provider => "qualified credential unavailable",
                SourceReadError::Proxy => "qualified proxy unavailable",
            })?;
        let (credential, plan) = vault
            .source_bearer(
                id,
                endpoint,
                self.revisions.provider,
                &secrets.provider,
                secrets.proxy.is_some(),
            )
            .await
            .map_err(|error| match error {
                crate::vault::Error::ProviderUnavailable
                | crate::vault::Error::GrantRejected
                | crate::vault::Error::RenewalUnconfirmed => error.message(),
                _ => "invalid source credential",
            })?;
        if let (Some(plan), Some(model)) = (plan, model)
            && !plan.connector().allows_model(model)
        {
            return Err("model is not included in this plan");
        }
        let key = credential.as_str();
        route.check_credential(key)?;
        let proxy_url = secrets
            .proxy
            .as_ref()
            .map(|raw| std::str::from_utf8(raw).map(str::to_owned))
            .transpose()
            .map_err(|_| "invalid proxy")?;
        let api_key = if key.starts_with(account_dispatch::SECRET) {
            if !cfg!(feature = "local-account-workspace")
                || proxy_url.is_some()
                || route.wire_api() != WireApi::Responses
                || !endpoint.starts_with("http://127.0.0.1:")
            {
                return Err("local account route unavailable");
            }
            let (attempt, body) = send.ok_or("account dispatch requires a bound attempt")?;
            account_dispatch::sign(key, id, attempt, body).ok_or("invalid account dispatch")?
        } else {
            key.to_owned()
        };
        let mut client = if let (Some(ingress), Some(pin), None, None, None) = (
            ingress,
            route.direct_ipv4(),
            self.revisions.proxy,
            proxy_url.as_ref(),
            secrets.proxy_tag,
        ) {
            ingress.direct_transport(route, pin)?
        } else {
            route.transport(
                proxy_url.as_deref(),
                self.revisions.proxy,
                secrets.proxy_tag,
            )?
        };
        client.plan = plan;
        let source = ProviderSource {
            id: id.to_string(),
            name: model.unwrap_or(endpoint).into(),
            base_url: endpoint.into(),
            api_key,
            wire_api: route.wire_api(),
            models: model.into_iter().map(str::to_owned).collect(),
            proxy_url,
        };
        Ok((source, client))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_revisions_identify_only_the_active_proxy() {
        let load = |provider, proxy, proxied| {
            SourceRevisions::from_profile(provider, proxy, proxied).map(|r| (r.provider, r.proxy))
        };
        assert_eq!(load(3, 0, false), Some((3, None)));
        assert_eq!(load(3, 5, false), Some((3, None)));
        assert_eq!(load(3, 5, true), Some((3, Some(5))));
        for (provider, proxy, proxied) in [(0, 4, true), (1, -1, false), (1, 0, true)] {
            assert_eq!(load(provider, proxy, proxied), None);
        }
    }

    #[test]
    fn checking_a_route_does_not_make_it_verified() {
        let id = Uuid::from_u128(2);
        let endpoint = "https://source.example/v1";
        let pin = Ipv4Addr::new(1, 1, 1, 1);
        let policy: OutboundPolicy = serde_json::from_value(json!({
            "text_sources": [{"source":id, "endpoint":endpoint, "ipv4":pin}]
        }))
        .unwrap();
        let mut record = json!({
            "source":id, "endpoint":endpoint, "provider_revision":3,
            "proxy_revision":0, "uses_proxy":false
        });
        let read = |record| serde_json::from_value::<SourceBinding>(record).unwrap();
        let unverified = read(record.clone());
        let check = unverified.for_check(&policy).unwrap();
        assert_eq!(check.outbound().direct_ipv4(), Some(pin));
        assert_eq!(
            unverified.verified(&policy).err(),
            Some("outbound approval changed since qualification")
        );
        record["direct_ipv4"] = json!(pin);
        let verified = read(record);
        assert_eq!(
            verified.verified(&policy).unwrap().outbound().direct_ipv4(),
            Some(pin)
        );
    }
}
