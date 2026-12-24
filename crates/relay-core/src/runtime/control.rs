use crate::usage::workload::{self, CodexUsageTask};
use crate::{
    CodexMemoryStage, DefaultServiceTier, GatewayRequestPolicy, UsageCallback, UsageEvent,
    UsageTransport, WireApi,
};
use reqwest::StatusCode;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const MAX_TRACKED_REQUEST_ORIGINS: usize = 4096;
pub(crate) const DEFAULT_ROUTE_RECOVERY_WINDOW_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CodexBackgroundTask {
    ActivitySummary,
    TaskTitle,
    Memory(CodexMemoryStage),
}

impl CodexBackgroundTask {
    pub(crate) const fn usage_task(self) -> &'static CodexUsageTask {
        match self {
            Self::ActivitySummary => &workload::ACTIVITY_SUMMARY,
            Self::TaskTitle => &workload::TASK_TITLE,
            Self::Memory(CodexMemoryStage::Extraction) => &workload::MEMORY_EXTRACTION,
            Self::Memory(CodexMemoryStage::Consolidation) => &workload::MEMORY_CONSOLIDATION,
        }
    }

    pub(crate) const fn origin(self) -> &'static str {
        self.usage_task().origin
    }

    pub(crate) const fn blocked_code(self) -> &'static str {
        self.usage_task().blocked
    }

    pub(crate) const fn blocked_status(self) -> StatusCode {
        match self {
            // An empty success would let the client mark a memory job complete.
            Self::Memory(_) => StatusCode::FORBIDDEN,
            Self::ActivitySummary | Self::TaskTitle => StatusCode::OK,
        }
    }
}

/// Mutable runtime controls that are changed by management commands while the
/// routing graph itself remains immutable for the lifetime of a runtime.
pub(crate) struct RuntimeControl {
    codex_background_tasks_enabled: AtomicBool,
    codex_memory_extraction_enabled: AtomicBool,
    codex_memory_consolidation_enabled: AtomicBool,
    codex_websockets_enabled: AtomicBool,
    block_degraded_routes_enabled: AtomicBool,
    route_recovery_enabled: AtomicBool,
    route_recovery_window_ms: AtomicU64,
    request_origins: Mutex<BTreeMap<String, &'static CodexUsageTask>>,
    pub(super) request_usage: Mutex<super::request_usage::RequestUsageRegistry>,
}

impl RuntimeControl {
    pub(super) fn new(policy: GatewayRequestPolicy, route_recovery_enabled: bool) -> Self {
        Self {
            codex_background_tasks_enabled: AtomicBool::new(policy.codex_background_tasks_enabled),
            codex_memory_extraction_enabled: AtomicBool::new(
                policy.codex_memory_extraction_enabled,
            ),
            codex_memory_consolidation_enabled: AtomicBool::new(
                policy.codex_memory_consolidation_enabled,
            ),
            codex_websockets_enabled: AtomicBool::new(policy.codex_websockets_enabled),
            block_degraded_routes_enabled: AtomicBool::new(policy.block_degraded_routes_enabled),
            route_recovery_enabled: AtomicBool::new(route_recovery_enabled),
            route_recovery_window_ms: AtomicU64::new(DEFAULT_ROUTE_RECOVERY_WINDOW_MS),
            request_origins: Mutex::new(BTreeMap::new()),
            request_usage: Mutex::default(),
        }
    }

    pub(crate) fn codex_background_tasks_enabled(&self) -> bool {
        self.codex_background_tasks_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_codex_background_tasks_enabled(&self, enabled: bool) {
        self.codex_background_tasks_enabled
            .store(enabled, Ordering::Release);
    }

    fn codex_memory_flag(&self, stage: CodexMemoryStage) -> &AtomicBool {
        match stage {
            CodexMemoryStage::Extraction => &self.codex_memory_extraction_enabled,
            CodexMemoryStage::Consolidation => &self.codex_memory_consolidation_enabled,
        }
    }

    pub(super) fn codex_memory_enabled(&self, stage: CodexMemoryStage) -> bool {
        self.codex_memory_flag(stage).load(Ordering::Acquire)
    }

    pub(super) fn set_codex_memory_enabled(&self, stage: CodexMemoryStage, enabled: bool) {
        self.codex_memory_flag(stage)
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn codex_websockets_enabled(&self) -> bool {
        self.codex_websockets_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_codex_websockets_enabled(&self, enabled: bool) {
        self.codex_websockets_enabled
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn block_degraded_routes_enabled(&self) -> bool {
        self.block_degraded_routes_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_block_degraded_routes_enabled(&self, enabled: bool) {
        self.block_degraded_routes_enabled
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn route_recovery_enabled(&self) -> bool {
        self.route_recovery_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_route_recovery_enabled(&self, enabled: bool) {
        self.route_recovery_enabled
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn route_recovery_window_ms(&self) -> u64 {
        self.route_recovery_window_ms.load(Ordering::Acquire)
    }

    pub(crate) fn set_route_recovery_window_ms(&self, window_ms: u64) {
        self.route_recovery_window_ms
            .store(window_ms.max(1_000), Ordering::Release);
    }

    pub(crate) fn mark_request_origin(&self, request_id: &str, origin: &'static CodexUsageTask) {
        let mut origins = crate::poison::mutex(&self.request_origins);
        origins.insert(request_id.to_string(), origin);
        if origins.len() > MAX_TRACKED_REQUEST_ORIGINS {
            let excess = origins.len() - MAX_TRACKED_REQUEST_ORIGINS;
            let expired_request_ids = origins.keys().take(excess).cloned().collect::<Vec<_>>();
            for request_id in expired_request_ids {
                origins.remove(&request_id);
            }
        }
    }

    pub(crate) fn request_origin(&self, request_id: &str) -> Option<&'static CodexUsageTask> {
        crate::poison::mutex(&self.request_origins)
            .get(request_id)
            .copied()
    }

    pub(super) fn block_codex_background_if_disabled(
        &self,
        usage: &UsageCallback,
        request_id: &str,
        local_key_id: &str,
        requested_model: &str,
        transport: UsageTransport,
        kind: CodexBackgroundTask,
    ) -> bool {
        let enabled = match kind {
            CodexBackgroundTask::Memory(stage) => self.codex_memory_enabled(stage),
            CodexBackgroundTask::ActivitySummary | CodexBackgroundTask::TaskTitle => {
                self.codex_background_tasks_enabled()
            }
        };
        if enabled {
            return false;
        }
        let status = kind.blocked_status();
        let event = UsageEvent {
            request_id: request_id.to_string(),
            attempt: 1,
            local_key_id: local_key_id.to_string(),
            source_id: "relay".to_string(),
            candidate_id: None,
            account_id: None,
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: None,
            routing: None,
            requested_model: Some(requested_model.to_string()),
            resolved_model: None,
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: WireApi::Responses,
            transport,
            service_tier: DefaultServiceTier::Standard,
            applied_service_tier: None,
            success: status.is_success(),
            http_status: status.as_u16(),
            error_category: Some(kind.blocked_code().into()),
            tool_use: Default::default(),
            cooldown_scope: None,
            retry_at_ms: None,
            consecutive_failures: None,
            latency_ms: 0,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: Some(0),
            cached_input_tokens: Some(0),
            cache_write_input_tokens: Some(0),
            cache_write_ttl: None,
            reasoning_tokens: Some(0),
            output_tokens: Some(0),
            total_tokens: Some(0),
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        };
        usage(event);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_policies_are_independent_and_preserve_existing_defaults() {
        use CodexMemoryStage::{Consolidation, Extraction};
        use std::sync::Arc;

        let control = RuntimeControl::new(GatewayRequestPolicy::default(), false);
        let events = Arc::new(Mutex::new(Vec::<UsageEvent>::new()));
        let usage: UsageCallback = Arc::new({
            let events = events.clone();
            move |event| events.lock().unwrap().push(event)
        });
        let blocked = |kind| {
            control.block_codex_background_if_disabled(
                &usage,
                "synthetic-request",
                "synthetic-key",
                "synthetic-model",
                UsageTransport::Websocket,
                kind,
            )
        };
        control.set_codex_background_tasks_enabled(false);
        assert!(blocked(CodexBackgroundTask::TaskTitle));
        assert!(!blocked(CodexBackgroundTask::Memory(Extraction)));
        assert!(!blocked(CodexBackgroundTask::Memory(Consolidation)));
        control.set_codex_memory_enabled(Extraction, false);
        assert!(blocked(CodexBackgroundTask::Memory(Extraction)));
        assert!(!blocked(CodexBackgroundTask::Memory(Consolidation)));
        control.set_codex_memory_enabled(Consolidation, false);
        control.set_codex_memory_enabled(Extraction, true);
        assert!(!blocked(CodexBackgroundTask::Memory(Extraction)));
        assert!(blocked(CodexBackgroundTask::Memory(Consolidation)));

        let events = events.lock().unwrap();
        let statuses = events
            .iter()
            .map(|event| event.http_status)
            .collect::<Vec<_>>();
        assert_eq!(statuses, [200, 403, 403]);
        assert!(events.iter().all(|event| event.total_tokens == Some(0)));
    }

    #[test]
    fn controls_default_to_enabled() {
        let options = crate::GatewayRuntimeOptions::default();
        let control = RuntimeControl::new(options.request_policy, options.route_recovery_enabled);
        assert!(control.codex_background_tasks_enabled());
        assert!(control.codex_websockets_enabled());
        assert!(control.block_degraded_routes_enabled());
        assert!(!control.route_recovery_enabled());
    }

    #[test]
    fn request_origin_registry_is_bounded() {
        let control = RuntimeControl::new(GatewayRequestPolicy::default(), false);
        for index in 0..=MAX_TRACKED_REQUEST_ORIGINS {
            control.mark_request_origin(&index.to_string(), &workload::WAKE);
        }
        assert_eq!(control.request_origin("0"), None);
        assert_eq!(control.request_origin("4096"), Some(&workload::WAKE));
    }
}
