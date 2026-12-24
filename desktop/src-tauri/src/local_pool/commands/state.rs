use crate::local_pool::{error::CommandError, state::DesktopState};
#[cfg(test)]
use std::collections::BTreeMap;
use tauri::State;
#[cfg(test)]
use zenith_relay_core::protocol::{DesktopCapabilities, GatewaySummary};
use zenith_relay_core::protocol::{RuntimeMemberIndex, RuntimeStateSnapshot};
mod snapshot;

pub(crate) use snapshot::{build_local_runtime_state, build_streaming_client_state};

#[cfg(test)]
use zenith_relay_core::PricingMetadata;
use zenith_relay_core::{CandidateRuntimeSnapshot, GatewayRuntime};

#[tauri::command]
pub async fn get_local_runtime_state(
    state: State<'_, DesktopState>,
) -> Result<RuntimeStateSnapshot, CommandError> {
    build_local_runtime_state(&state).await
}

#[tauri::command]
pub async fn record_local_performance_sample(
    name: String,
    duration_ms: f64,
    context: Option<String>,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let session = crate::diagnostics::DebugSession::capture();
    state
        .telemetry
        .record_performance_async(name, duration_ms, context, move || {
            session.is_some_and(crate::diagnostics::DebugSession::is_current)
        })
        .await
        .map_err(Into::into)
}

fn rotation_activity(
    runtime: Option<&GatewayRuntime>,
) -> (Vec<CandidateRuntimeSnapshot>, Option<usize>) {
    let Some(runtime) = runtime else {
        return Default::default();
    };
    (
        runtime.candidate_runtime_order_for_key(super::pool::SYSTEM_GATEWAY_KEY_ID),
        runtime.queued_requests(),
    )
}

#[tauri::command]
pub async fn get_local_runtime_order(
    state: State<'_, DesktopState>,
) -> Result<RuntimeRoutingView, CommandError> {
    let (routing_order, queued) = rotation_activity(state.gateway.runtime().await.as_deref());
    let pool_rotation = state
        .pool_rotation_projection
        .lock()
        .map_err(|_| {
            crate::local_pool::error::LocalPoolError::invalid_state(
                "pool rotation projection lock poisoned",
            )
        })?
        .as_ref()
        .map(|(revision, projection)| {
            let members =
                RuntimeMemberIndex::new(&routing_order, zenith_relay_core::unix_time_ms());
            let mut view = projection.view(&members);
            view.inventory_revision = *revision;
            view.queued_requests = queued;
            view
        });
    Ok(RuntimeRoutingView {
        routing_order,
        pool_rotation,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRoutingView {
    routing_order: Vec<CandidateRuntimeSnapshot>,
    pool_rotation: Option<zenith_relay_core::protocol::PoolRotationView>,
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    #[test]
    fn local_snapshot_omits_retired_fields_and_accepts_legacy_transport_flag() {
        let policy = zenith_relay_core::GatewayRequestPolicy {
            codex_memory_consolidation_enabled: false,
            ..Default::default()
        };
        let local = serde_json::to_value(RuntimeStateSnapshot {
            schema_version: 1,
            weekly_capacity_revision: 0,
            gateway: GatewaySummary {
                tool_policy: Default::default(),
                pool_routing: None,
                pool_rotation: Default::default(),
                running: false,
                lifecycle: None,
                base_url: "http://127.0.0.1:14998/v1".into(),
                candidate_count: 0,
                visible_model_ids: Vec::new(),
                max_retry_candidates: 3,
                default_service_tier: Default::default(),
                models: Vec::new(),
                model_catalog: BTreeMap::new(),
                account_sale_discounts: Default::default(),
                common_proxy_configured: false,
                common_proxy_available: false,
                common_proxy_id: None,
                account_proxy_required: false,
                quota_request_timeout_seconds: 20,
                request_policy: policy,
                chatgpt_retry_until_available: false,
                codex_text_models_enabled: false,
                routing_order: Vec::new(),
            },
            platform: "test".into(),
            capabilities: DesktopCapabilities::current(),
            sources: Vec::new(),
            accounts: Vec::new(),
            automations: Vec::new(),
            wake_history: Vec::new(),
            warnings: Vec::new(),
            pricing: PricingMetadata::default(),
        })
        .unwrap();
        assert!(local.get("runtimeTarget").is_none());
        assert!(local.get("configurationRevision").is_none());
        assert!(local["gateway"].get("basisPointsEnabled").is_none());
        assert!(local["gateway"].get("requestPolicy").is_none());
        assert_eq!(local["gateway"]["codexMemoryConsolidationEnabled"], false);
        assert_eq!(local["gateway"]["chatgptRetryUntilAvailable"], false);
        for legacy_enabled in [false, true] {
            let mut legacy_gateway = local["gateway"].clone();
            legacy_gateway["basisPointsEnabled"] = legacy_enabled.into();
            let fields = legacy_gateway.as_object_mut().unwrap();
            fields.remove("codexBackgroundTasksEnabled");
            fields.remove("codexMemoryExtractionEnabled");
            fields.remove("codexWebsocketsEnabled");
            fields.remove("blockDegradedRoutesEnabled");
            let gateway: GatewaySummary = serde_json::from_value(legacy_gateway).unwrap();
            assert_eq!(gateway.request_policy, policy);
            assert_eq!(serde_json::to_value(gateway).unwrap(), local["gateway"]);
        }
        let mut incomplete = local["gateway"].clone();
        incomplete
            .as_object_mut()
            .unwrap()
            .remove("chatgptRetryUntilAvailable");
        assert!(serde_json::from_value::<GatewaySummary>(incomplete).is_err());
        let mut capability_fields = local["capabilities"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        capability_fields.sort_unstable();
        assert_eq!(capability_fields, ["accountConnectors", "features"]);
        assert!(
            !local["capabilities"]["accountConnectors"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
