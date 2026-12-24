use serde::{Deserialize, Serialize};

/// Operation sampled locally when a route batch finds the writer busy.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum StoreWriter {
    Other = 0,
    Usage,
    State,
    Maintenance,
    Capacity,
    Affinity,
    Performance,
}

/// Successful route transactions only. Excludes connection wait and rollback.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AffinityBatchTiming {
    pub batches: u64,
    pub write_us: u64,
    pub commit_us: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_busy_writer: Option<StoreWriter>,
}

/// Single durable affinity write. A missing wait means the store did not report it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AffinityWriteTiming {
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases: Option<AffinityBatchTiming>,
    pub failed: bool,
}

/// Subphases of the first reservation, not additional request time.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteReservationDiagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_restore_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_restore_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_lock_wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_activity_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_refresh_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_store: Option<AffinityWriteTiming>,
}
