use crate::model_metadata::ModelMetadataCatalog;
use crate::runtime::{
    RuntimeCandidatePolicy, RuntimeSource, RuntimeSourceState,
    provider_state::RuntimeSourceExecutor,
};
use crate::sources::checked_source_recovery_delay_ms;
use crate::{
    CandidateKind, Error, ModelEndpointCapability, ModelRegistry, PoolScheduler, ProviderSource,
    Result, RuntimeCandidate, SourceConnector, SourceProtocolBinding, SourceProtocolConfig,
    WireApi,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

#[derive(Debug)]
pub enum RuntimeSourcePrepareError {
    Protocol(Error),
    Configuration(Error),
}

impl From<RuntimeSourcePrepareError> for Error {
    fn from(error: RuntimeSourcePrepareError) -> Self {
        match error {
            RuntimeSourcePrepareError::Protocol(error)
            | RuntimeSourcePrepareError::Configuration(error) => error,
        }
    }
}

/// A source prepared by Core against one reference catalog snapshot.
pub struct PreparedRuntimeSource {
    executor: RuntimeSourceExecutor,
    candidate: Option<RuntimeCandidate>,
    configured_models: Vec<String>,
    recovery_delay_ms: u64,
}

impl PreparedRuntimeSource {
    /// Hosted admits one exact model and wire. Do not project the local
    /// gateway's other client protocols onto this dispatch permit.
    pub(super) fn hosted_text(source: ProviderSource) -> Result<Self> {
        let config = SourceProtocolConfig {
            endpoint_hint: Some(source.wire_api),
            ..Default::default()
        };
        let capabilities = config.effective_capabilities(&source.base_url, &source.models);
        let binding = SourceProtocolBinding::legacy(source.wire_api, &source.models);
        Self::from_resolved(
            source,
            &RuntimeCandidatePolicy::default(),
            0,
            None,
            vec![binding],
            capabilities,
        )
    }

    pub fn new(
        source: ProviderSource,
        protocol_config: &SourceProtocolConfig,
        legacy_bindings: &[SourceProtocolBinding],
        policy: RuntimeCandidatePolicy,
        recovery_delay_seconds: u64,
        last_used_at_ms: Option<u64>,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> std::result::Result<Self, RuntimeSourcePrepareError> {
        let resolved = protocol_config.resolve_snapshot(
            &source.base_url,
            &source.models,
            legacy_bindings,
            source.wire_api,
            reference_catalog,
        );
        Self::from_resolved(
            source,
            &policy,
            recovery_delay_seconds,
            last_used_at_ms,
            resolved
                .bindings
                .map_err(RuntimeSourcePrepareError::Protocol)?,
            resolved.config.capabilities,
        )
        .map_err(RuntimeSourcePrepareError::Configuration)
    }

    fn from_resolved(
        source: ProviderSource,
        policy: &RuntimeCandidatePolicy,
        recovery_delay_seconds: u64,
        last_used_at_ms: Option<u64>,
        bindings: Vec<SourceProtocolBinding>,
        capabilities: Vec<ModelEndpointCapability>,
    ) -> Result<Self> {
        source.validate()?;
        let policy = policy.prepare(CandidateKind::ApiSource)?;
        let recovery_delay_ms = checked_source_recovery_delay_ms(recovery_delay_seconds)?;
        let connector = SourceConnector::with_owned_bindings(&source, bindings)?;
        let executor = RuntimeSourceExecutor::new(connector, capabilities)?;
        let candidate = executor.is_routable().then(|| {
            let mut candidate = source_candidate(&source, &executor, last_used_at_ms);
            policy.apply(&mut candidate);
            candidate
        });
        Ok(Self {
            executor,
            candidate,
            configured_models: source.models,
            recovery_delay_ms,
        })
    }

    pub fn is_routable(&self) -> bool {
        self.candidate.is_some()
    }

    /// Test the host's real runtime publication with a loopback-only TLS peer.
    #[cfg(feature = "loopback-fixtures")]
    #[doc(hidden)]
    pub fn with_fixture_transport(mut self, http: reqwest::Client) -> Self {
        self.executor.proxy_clients = Some(Box::new(crate::runtime::RuntimeHttpClients {
            websocket: http.clone(),
            http,
            direct: false,
            proxy: None,
        }));
        self
    }

    /// Bind the generation read alongside this source's execution credential.
    pub fn with_authorization_revision(
        mut self,
        revision: Option<crate::providers::partner::AuthorizationRevision>,
    ) -> Self {
        self.executor.authorization_revision = revision;
        self
    }

    pub fn bind_key_access(
        mut self,
        access: crate::providers::keys::KeyAccess,
        quota: crate::quota::ProviderQuota,
    ) -> std::result::Result<Self, RuntimeSourcePrepareError> {
        self.executor
            .connector
            .validate_key_access(access)
            .map_err(RuntimeSourcePrepareError::Configuration)?;
        if !quota.valid() || (!access.connector.subscription() && !quota.windows.is_empty()) {
            return Err(RuntimeSourcePrepareError::Configuration(Error::Validation(
                "invalid provider quota evidence".into(),
            )));
        }
        if let Some(candidate) = self.candidate.as_mut() {
            candidate.key_access = Some(access);
            candidate.provider_quota = quota;
        }
        Ok(self)
    }
}

impl RuntimeSource {
    pub(in crate::runtime) fn prepare(
        self,
        reference_catalog: Option<&ModelMetadataCatalog>,
    ) -> std::result::Result<PreparedRuntimeSource, RuntimeSourcePrepareError> {
        PreparedRuntimeSource::new(
            self.source,
            &self.protocol_config,
            &self.protocol_bindings,
            self.policy,
            self.recovery_delay_seconds,
            self.last_used_at_ms,
            reference_catalog,
        )
    }
}

fn source_candidate(
    source: &ProviderSource,
    executor: &RuntimeSourceExecutor,
    last_used_at_ms: Option<u64>,
) -> RuntimeCandidate {
    let mut model_protocols = BTreeMap::<String, BTreeSet<WireApi>>::new();
    for binding in executor.connector.protocol_bindings() {
        for model in &binding.model_ids {
            model_protocols
                .entry(crate::model_id_key(model))
                .or_default()
                .insert(binding.wire_api);
        }
    }
    let cohort = crate::sources::normalized_base_url(&source.base_url)
        .map(|url| RuntimeCandidate::source_cohort(url.as_str(), source.wire_api))
        .unwrap_or_else(|_| RuntimeCandidate::source_cohort(&source.base_url, source.wire_api));
    let behavior = executor
        .connector
        .partner()
        .map(crate::providers::client_profile::BehaviorProfile::for_partner);
    RuntimeCandidate {
        models: crate::sources::catalog_models_with_route(&source.models, |key| {
            model_protocols.contains_key(key)
        })
        .into_iter()
        .collect(),
        model_protocols,
        last_used_at: last_used_at_ms,
        cohort,
        behavior,
        ..RuntimeCandidate::configured(
            CandidateKind::ApiSource,
            source.id.clone(),
            source.id.clone(),
            source.wire_api,
        )
    }
}

pub(super) fn build_sources(
    sources: impl IntoIterator<Item = Result<PreparedRuntimeSource>>,
    registry: &mut ModelRegistry,
    scheduler: &mut PoolScheduler,
) -> Result<RuntimeSourceState> {
    let mut executors = BTreeMap::new();
    let mut recovery_delays_ms = BTreeMap::new();
    for source in sources {
        let PreparedRuntimeSource {
            executor,
            candidate,
            configured_models,
            recovery_delay_ms,
        } = source?;
        let source_id = executor.connector.id.clone();
        if executors.contains_key(&source_id) {
            return Err(Error::Validation("source ids must be unique".to_string()));
        }
        if let Some(candidate) = candidate {
            registry.replace(source_id.clone(), configured_models);
            scheduler.upsert(candidate);
            if recovery_delay_ms > 0 {
                recovery_delays_ms.insert(source_id.clone(), recovery_delay_ms);
            }
        }
        executors.insert(source_id, executor);
    }
    Ok(RuntimeSourceState {
        sources: executors,
        recovery_delays_ms: Mutex::new(recovery_delays_ms),
    })
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use crate::providers::keys::{KEY_ENDPOINTS, KeyAccess, KeyConnector};

    #[test]
    fn every_advertised_key_endpoint_builds_a_real_executor_with_scoped_auth() {
        for endpoint in KEY_ENDPOINTS {
            let access = KeyAccess {
                connector: endpoint.connector,
                grant_expires_at_ms: None,
                extra_usage_disabled: endpoint.subscription,
                reserve_basis_points: 0,
            };
            let key = match endpoint.connector {
                KeyConnector::KimiCode => "sk-kimi-test",
                KeyConnector::MinimaxPlan => "sk-cp-test",
                _ => "metered-test",
            };
            let source = ProviderSource {
                id: "source".into(),
                name: "test".into(),
                base_url: endpoint.base_url.into(),
                api_key: key.into(),
                wire_api: endpoint.upstream[0],
                models: vec!["fixture-model".into()],
                proxy_url: None,
            };
            let mut config = SourceProtocolConfig::automatic(&source.base_url);
            access.bind_protocol(&source.base_url, &mut config).unwrap();
            let prepared =
                PreparedRuntimeSource::new(source, &config, &[], Default::default(), 0, None, None)
                    .unwrap()
                    .bind_key_access(access, Default::default())
                    .unwrap();
            assert!(prepared.is_routable(), "{endpoint:?}");
            let candidate = prepared.candidate.unwrap();
            assert_eq!(candidate.kind, CandidateKind::ApiSource);
            assert_eq!(candidate.key_access, Some(access));
            assert!(candidate.account_id.is_none());
            let connector = prepared.executor.connector;
            for &upstream in endpoint.upstream {
                let binding = SourceProtocolBinding::legacy(upstream, &["fixture-model".into()]);
                let (name, value) = connector.authorization_for_binding(&binding);
                assert!(value.is_sensitive());
                let header = match upstream {
                    WireApi::Gemini | WireApi::GeminiInteractions => "x-goog-api-key",
                    WireApi::Messages
                        if !matches!(
                            endpoint.connector,
                            KeyConnector::Openrouter
                                | KeyConnector::Meta
                                | KeyConnector::Moonshot
                                | KeyConnector::Huggingface
                        ) =>
                    {
                        "x-api-key"
                    }
                    _ => "authorization",
                };
                assert_eq!(name, header, "{endpoint:?}");
            }
            for binding in connector.protocol_bindings() {
                let upstream = binding.upstream_protocol().wire_api();
                assert!(endpoint.upstream.contains(&upstream));
            }
        }
    }
}

#[cfg(test)]
mod cohort_tests {
    use super::*;

    fn cohort(id: &str, base_url: &str, wire_api: WireApi, api_key: &str) -> String {
        let source = ProviderSource {
            id: id.into(),
            name: id.into(),
            base_url: base_url.into(),
            api_key: api_key.into(),
            wire_api,
            models: vec!["fixture-model".into()],
            proxy_url: None,
        };
        let config = SourceProtocolConfig::automatic(&source.base_url);
        PreparedRuntimeSource::new(source, &config, &[], Default::default(), 0, None, None)
            .expect("source prepares")
            .candidate
            .expect("source is routable")
            .cohort
    }

    #[test]
    fn source_cohort_tracks_normalized_endpoint_and_wire_but_not_secret_or_id() {
        let baseline = cohort(
            "a",
            "https://api.example.test/v1",
            WireApi::Responses,
            "secret-a",
        );
        assert_eq!(
            cohort(
                "b",
                "https://api.example.test/v1/",
                WireApi::Responses,
                "secret-b"
            ),
            baseline
        );
        assert_eq!(
            cohort(
                "c",
                "https://api.example.test/v1/responses",
                WireApi::Responses,
                "secret-c"
            ),
            baseline
        );
        assert_ne!(
            cohort(
                "a",
                "https://other.example.test/v1",
                WireApi::Responses,
                "secret-a"
            ),
            baseline
        );
        assert_ne!(
            cohort(
                "a",
                "https://api.example.test/v1",
                WireApi::ChatCompletions,
                "secret-a"
            ),
            baseline
        );
    }
}
