use serde::Deserialize;

/// Omitted values mean automatic admission. Explicit ceilings never reserve
/// capacity, disable pressure checks or grant access to a supplier.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TextRequestLimits {
    #[serde(alias = "max_concurrent_requests")]
    pub per_worker: Option<usize>,
    #[serde(alias = "max_concurrent_per_workspace")]
    pub per_workspace: Option<usize>,
    pub max_queue_requests: Option<usize>,
    pub max_queue_memory_mb: Option<usize>,
    pub max_queue_wait_seconds: Option<usize>,
    pub max_websocket_connections: Option<usize>,
    pub max_image_requests: Option<usize>,
    pub max_token_count_requests: Option<usize>,
    pub max_requests_per_second: Option<usize>,
    /// Opt in to filling an omitted HTTP output limit. Cold start and ceiling.
    pub adaptive_output_tokens: Option<usize>,
}

impl TextRequestLimits {
    pub(crate) const MAX_PER_WORKER: usize = 1024;
    pub(crate) const MAX_RETAINED_MIB: usize = 1024;
    pub(crate) const MAX_WAIT_SECONDS: usize = 30;

    pub(crate) fn ceiling(self) -> usize {
        self.per_worker.unwrap_or(Self::MAX_PER_WORKER)
    }

    pub(crate) fn wait_seconds(self) -> usize {
        self.max_queue_wait_seconds
            .unwrap_or(Self::MAX_WAIT_SECONDS)
    }

    pub(crate) fn validate(self) -> Result<(), &'static str> {
        for (value, maximum) in [
            (self.per_worker, Self::MAX_PER_WORKER),
            (self.per_workspace, self.ceiling()),
            (self.max_queue_requests, Self::MAX_PER_WORKER),
            (self.max_queue_memory_mb, Self::MAX_RETAINED_MIB),
            (self.max_queue_wait_seconds, Self::MAX_WAIT_SECONDS),
            (self.max_websocket_connections, super::WebSocketLimits::MAX),
            (self.max_image_requests, Self::MAX_PER_WORKER),
            (self.max_token_count_requests, Self::MAX_PER_WORKER),
            (self.max_requests_per_second, 1_000_000),
            (self.adaptive_output_tokens, 1_000_000),
        ] {
            if value.is_some_and(|n| !(1..=maximum).contains(&n)) {
                return Err("invalid text request limits");
            }
        }
        Ok(())
    }
}
