use super::*;
use crate::WireApi;
use crate::runtime::provider_state::RuntimeSourceExecutor;
use std::time::Duration;

pub(super) fn build_sources(
    sources: Vec<RuntimeSource>,
    registry: &mut ModelRegistry,
    scheduler: &mut PoolScheduler,
    reference_catalog: Option<&crate::model_metadata::ModelMetadataCatalog>,
) -> Result<RuntimeSourceState> {
    let discovery_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut executors = BTreeMap::new();
    let mut recovery_delays_ms = BTreeMap::new();
    for source in sources {
        source.source.validate()?;
        if source.weight == 0 {
            return Err(Error::Validation(
                "source weight must be at least one".to_string(),
            ));
        }
        if source.recovery_delay_seconds > crate::MAX_SOURCE_RECOVERY_DELAY_SECONDS {
            return Err(Error::Validation(
                "source recovery delay must not exceed 24 hours".to_string(),
            ));
        }
        if executors.contains_key(&source.source.id) {
            return Err(Error::Validation("source ids must be unique".to_string()));
        }
        let resolved = source.protocol_config.resolve_snapshot(
            &source.source.base_url,
            &source.source.models,
            &source.protocol_bindings,
            source.source.wire_api,
            reference_catalog,
        );
        let source_id = source.source.id.clone();
        let connector = SourceConnector::with_owned_bindings(&source.source, resolved.bindings?)?;
        let executor = RuntimeSourceExecutor::new(connector, resolved.config.capabilities)?;
        let mut model_protocols = BTreeMap::<String, BTreeSet<WireApi>>::new();
        for binding in executor.connector.protocol_bindings() {
            for model in &binding.model_ids {
                model_protocols
                    .entry(crate::model_id_key(model))
                    .or_default()
                    .insert(binding.wire_api);
            }
        }
        if executor.is_routable() {
            let models = crate::sources::catalog_models_with_route(&source.source.models, |key| {
                model_protocols.contains_key(key)
            })
            .into_iter()
            .collect();
            let candidate = RuntimeCandidate {
                id: source_id.clone(),
                kind: CandidateKind::ApiSource,
                source_id: source_id.clone(),
                account_id: None,
                protocol: source.source.wire_api,
                models,
                native_images: false,
                model_protocols,
                enabled: source.enabled,
                draining: source.draining,
                priority: source.priority,
                weight: source.weight,
                model_rules: model_rules(&source.allowed_models, &source.excluded_models),
                health: CandidateHealth::Healthy,
                quota: CandidateQuota::Unknown,
                provider_credits_micro_units: None,
                provider_credits_unlimited: false,
                provider_credits_observed_at_ms: None,
                quota_updated_at_ms: None,
                quota_reset_at_ms: None,
                cooldowns: BTreeMap::new(),
                last_used_at: source.last_used_at_ms,

                secret_available: true,
            };
            registry.replace(source_id.clone(), source.source.models.iter());
            scheduler.upsert(candidate);
            if source.recovery_delay_seconds > 0 {
                recovery_delays_ms.insert(
                    source_id.clone(),
                    source.recovery_delay_seconds.saturating_mul(1_000),
                );
            }
        }
        executors.insert(source_id, executor);
    }
    Ok(RuntimeSourceState {
        discovery_client,
        sources: executors,
        recovery_delays_ms: Mutex::new(recovery_delays_ms),
    })
}
