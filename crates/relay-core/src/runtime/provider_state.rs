use super::{
    CachedModelManifest, ChatGptAccountExecutor, PassiveQuotaState, RuntimeHttpClients,
    RuntimeTeamBreakerCallback, catalog_hints, clients,
};
use crate::model_metadata::ModelMetadataCatalogHandle;
use crate::{
    ModelEndpointCapability, Result, SourceConnector, SourceProtocolBinding, UpstreamProtocol,
    WireApi, model_id_key,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Configured source graph and its existing per-source clients. Policy commits
/// acquire the scheduler before recovery_delays_ms; readers copy a delay before
/// entering the scheduler. Connection changes still replace the routing graph.
pub(super) struct RuntimeSourceState {
    /// An API source's ID is its scheduler candidate ID across all protocols.
    pub(super) sources: BTreeMap<String, RuntimeSourceExecutor>,
    pub(super) recovery_delays_ms: Mutex<BTreeMap<String, u64>>,
}

impl RuntimeSourceState {
    pub(super) fn candidate(&self, id: &str) -> Option<&RuntimeSourceExecutor> {
        self.sources.get(id).filter(|source| source.is_routable())
    }
}

pub(super) struct RuntimeSourceExecutor {
    pub(super) connector: SourceConnector,
    pub(super) authorization_revision: Option<crate::providers::partner::AuthorizationRevision>,
    pub(super) rejected_child: std::sync::OnceLock<crate::providers::partner::MuseRejection>,
    pub(super) proxy_clients: Option<Box<RuntimeHttpClients>>,
    // Evidence belongs to a physical endpoint, not each client projection.
    capabilities: BTreeMap<WireApi, BTreeMap<String, ModelEndpointCapability>>,
}

impl RuntimeSourceExecutor {
    pub(super) fn new(
        connector: SourceConnector,
        effective_capabilities: Vec<ModelEndpointCapability>,
    ) -> Result<Self> {
        let mut capabilities = BTreeMap::<_, BTreeMap<_, _>>::new();
        let mut proxy_clients = None;
        if !connector.protocol_bindings().is_empty() {
            if let Some(proxy) = connector.proxy.as_ref() {
                proxy_clients = Some(Box::new(RuntimeHttpClients::new(Some(proxy))?));
            }
            for capability in effective_capabilities {
                capabilities
                    .entry(capability.upstream_wire_api)
                    .or_default()
                    .insert(model_id_key(&capability.model_id), capability);
            }
        }
        Ok(Self {
            connector,
            authorization_revision: None,
            rejected_child: Default::default(),
            proxy_clients,
            capabilities,
        })
    }

    pub(super) fn is_routable(&self) -> bool {
        !self.connector.protocol_bindings().is_empty()
    }

    pub(super) fn route_capability(
        &self,
        binding: &SourceProtocolBinding,
        canonical_model: &str,
    ) -> Option<&ModelEndpointCapability> {
        self.capabilities
            .get(&binding.upstream_protocol().wire_api())?
            .get(&model_id_key(canonical_model))
    }

    pub(super) fn offers_other_upstream(&self, upstream: UpstreamProtocol) -> bool {
        self.connector
            .protocol_bindings()
            .iter()
            .any(|binding| binding.upstream_protocol() != upstream)
    }
}

/// Account executors, principal groups and passive observations share the graph
/// lifetime. Quota observations, breaker suppression and callback registration
/// retain their independent locks instead of an aggregate account-state lock.
pub(super) struct RuntimeAccountState {
    pub(super) executors: BTreeMap<String, ChatGptAccountExecutor>,
    pub(super) access_prefetch: Arc<tokio::sync::Mutex<()>>,
    pub(super) team_members: BTreeMap<String, BTreeSet<String>>,
    pub(super) team_breaker_recent: Mutex<BTreeMap<String, u64>>,
    pub(super) team_breaker_callback: Arc<Mutex<RuntimeTeamBreakerCallback>>,
    pub(super) passive_quotas: Mutex<BTreeMap<String, PassiveQuotaState>>,
}

/// Provider evidence is separate from editable model policy and conversation
/// ownership. Each existing cache retains its own lock, limits and invalidation;
/// catalog-hint callbacks are copied out before they run.
pub(super) struct RuntimeProviderMetadata {
    pub(super) reference_catalog: Option<ModelMetadataCatalogHandle>,
    pub(super) codex_manifests: Mutex<BTreeMap<String, CachedModelManifest>>,
    pub(super) official_codex_modes: Mutex<BTreeMap<String, Value>>,
    pub(super) websocket_transport_observations:
        Mutex<BTreeMap<(String, String), clients::WebsocketTransportObservation>>,
    pub(super) catalog_hints: Mutex<BTreeMap<String, catalog_hints::CatalogHint>>,
    pub(super) catalog_hint_callback: Mutex<catalog_hints::CatalogHintCallback>,
}

impl RuntimeProviderMetadata {
    pub(super) fn new(reference_catalog: Option<ModelMetadataCatalogHandle>) -> Self {
        Self {
            reference_catalog,
            codex_manifests: Mutex::new(BTreeMap::new()),
            official_codex_modes: Mutex::new(BTreeMap::new()),
            websocket_transport_observations: Mutex::new(BTreeMap::new()),
            catalog_hints: Mutex::new(BTreeMap::new()),
            catalog_hint_callback: Mutex::new(Arc::new(|_, _| false)),
        }
    }
}
