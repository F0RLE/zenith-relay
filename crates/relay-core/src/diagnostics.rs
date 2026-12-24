/// Read-only cache accounting; report categories individually, separate from RSS.
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheMemoryDiagnostics {
    pub key: &'static str,
    pub entries: Option<usize>,
    pub bytes: Option<usize>,
    pub limit_bytes: Option<usize>,
    pub basis: &'static str,
}
