use crate::error_codes;
use crate::{DefaultServiceTier, UsageCallback, UsageEvent, UsageTransport, WireApi};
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
    MemoryExtraction,
    MemoryConsolidation,
}

impl CodexBackgroundTask {
    pub(crate) const fn origin(self) -> &'static str {
        match self {
            Self::ActivitySummary => "activity_summary",
            Self::TaskTitle => "task_title",
            Self::MemoryExtraction => "memory_extraction",
            Self::MemoryConsolidation => "memory_consolidation",
        }
    }

    pub(crate) const fn blocked_code(self) -> &'static str {
        match self {
            Self::ActivitySummary => error_codes::CODEX_BACKGROUND_BLOCKED_ACTIVITY_SUMMARY,
            Self::TaskTitle => error_codes::CODEX_BACKGROUND_BLOCKED_TASK_TITLE,
            Self::MemoryExtraction => error_codes::CODEX_BACKGROUND_BLOCKED_MEMORY_EXTRACTION,
            Self::MemoryConsolidation => error_codes::CODEX_BACKGROUND_BLOCKED_MEMORY_CONSOLIDATION,
        }
    }

    pub(crate) const fn blocked_status(self) -> StatusCode {
        match self {
            // An empty success would let the client mark a memory job complete.
            Self::MemoryExtraction | Self::MemoryConsolidation => StatusCode::FORBIDDEN,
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
    request_origins: Mutex<BTreeMap<String, &'static str>>,
    pub(super) request_usage: Mutex<super::request_usage::RequestUsageRegistry>,
}

impl Default for RuntimeControl {
    fn default() -> Self {
        Self {
            codex_background_tasks_enabled: AtomicBool::new(true),
            codex_memory_extraction_enabled: AtomicBool::new(true),
            codex_memory_consolidation_enabled: AtomicBool::new(true),
            codex_websockets_enabled: AtomicBool::new(true),
            block_degraded_routes_enabled: AtomicBool::new(true),
            route_recovery_enabled: AtomicBool::new(false),
            route_recovery_window_ms: AtomicU64::new(DEFAULT_ROUTE_RECOVERY_WINDOW_MS),
            request_origins: Mutex::new(BTreeMap::new()),
            request_usage: Mutex::default(),
        }
    }
}

impl RuntimeControl {
    pub(crate) fn codex_background_tasks_enabled(&self) -> bool {
        self.codex_background_tasks_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn set_codex_background_tasks_enabled(&self, enabled: bool) {
        self.codex_background_tasks_enabled
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn codex_background_request_enabled(&self, kind: &str) -> bool {
        const EXTRACTION: &str = CodexBackgroundTask::MemoryExtraction.origin();
        const CONSOLIDATION: &str = CodexBackgroundTask::MemoryConsolidation.origin();
        match kind {
            EXTRACTION => self.codex_memory_extraction_enabled.load(Ordering::Acquire),
            CONSOLIDATION => self
                .codex_memory_consolidation_enabled
                .load(Ordering::Acquire),
            _ => self.codex_background_tasks_enabled(),
        }
    }

    pub(crate) fn set_codex_memory_extraction_enabled(&self, enabled: bool) {
        self.codex_memory_extraction_enabled
            .store(enabled, Ordering::Release);
    }

    pub(crate) fn set_codex_memory_consolidation_enabled(&self, enabled: bool) {
        self.codex_memory_consolidation_enabled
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

    pub(crate) fn mark_request_origin(&self, request_id: &str, origin: &'static str) {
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

    pub(crate) fn request_origin(&self, request_id: &str) -> Option<&'static str> {
        crate::poison::mutex(&self.request_origins)
            .get(request_id)
            .copied()
    }

    pub(crate) fn blocked_codex_background_event(
        &self,
        usage: &UsageCallback,
        request_id: &str,
        local_key_id: &str,
        requested_model: &str,
        transport: UsageTransport,
        kind: CodexBackgroundTask,
    ) {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_policies_are_independent_and_preserve_existing_defaults() {
        let control = RuntimeControl::default();
        control.set_codex_background_tasks_enabled(false);
        assert!(!control.codex_background_request_enabled("task_title"));
        assert!(control.codex_background_request_enabled("memory_extraction"));
        assert!(control.codex_background_request_enabled("memory_consolidation"));
        control.set_codex_memory_extraction_enabled(false);
        assert!(!control.codex_background_request_enabled("memory_extraction"));
        assert!(control.codex_background_request_enabled("memory_consolidation"));
        control.set_codex_memory_consolidation_enabled(false);
        control.set_codex_memory_extraction_enabled(true);
        assert!(control.codex_background_request_enabled("memory_extraction"));
        assert!(!control.codex_background_request_enabled("memory_consolidation"));
        assert!(!control.codex_background_tasks_enabled());
    }

    #[test]
    fn controls_default_to_enabled() {
        let control = RuntimeControl::default();
        assert!(control.codex_background_tasks_enabled());
        assert!(control.codex_websockets_enabled());
        assert!(control.block_degraded_routes_enabled());
        assert!(!control.route_recovery_enabled());
    }

    #[test]
    fn request_origin_registry_is_bounded() {
        let control = RuntimeControl::default();
        for index in 0..=MAX_TRACKED_REQUEST_ORIGINS {
            control.mark_request_origin(&index.to_string(), "test");
        }
        assert_eq!(control.request_origin("0"), None);
        assert_eq!(control.request_origin("4096"), Some("test"));
    }
}
