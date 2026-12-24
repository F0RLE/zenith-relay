use super::ProviderSourceRecord;
use chrono::Utc;
use zenith_relay_core::{SourceCatalogIssue, SourceDiscovery, error_codes};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCatalogStatus {
    Complete,
    Partial,
    Failed,
    Manual,
}

impl SourceCatalogStatus {
    fn test_status(self) -> &'static str {
        match self {
            Self::Complete => "ok",
            Self::Partial | Self::Failed => "error",
            Self::Manual => "manual",
        }
    }
}

impl ProviderSourceRecord {
    pub(in crate::local_pool) fn has_manual_catalog(&self) -> bool {
        self.last_test_status.as_deref() == Some(SourceCatalogStatus::Manual.test_status())
    }

    pub(in crate::local_pool) fn normalize_and_validate_catalog(&mut self) -> Result<(), String> {
        self.normalize();
        self.validate_protocol_bindings()
    }

    /// Replacing an unverified principal is not a token refresh. Retain
    /// operator settings, but never project the old owner's observations.
    pub(in crate::local_pool) fn forget_grant_observations(&mut self) {
        self.protocol_config.invalidate(&self.base_url);
        self.detected_model_prices.clear();
        self.catalog_issue = None;
        self.last_error = None;
        self.last_test_at = None;
        if !self.has_manual_catalog() {
            self.last_test_status = None;
            self.models.clear();
            for binding in &mut self.protocol_bindings {
                binding.model_ids.clear();
            }
        }
    }

    pub(in crate::local_pool) fn use_manual_catalog(&mut self) -> Result<(), String> {
        self.normalize();
        self.protocol_bindings = self
            .protocol_config
            .resolve(
                &self.base_url,
                &self.models,
                &self.protocol_bindings,
                self.wire_api,
            )
            .map_err(|error| error.to_string())?;
        self.validate_protocol_bindings()?;
        self.record_catalog_check(SourceCatalogStatus::Manual, None);
        Ok(())
    }

    pub(in crate::local_pool) fn apply_discovered_catalog(
        &mut self,
        discovery: &SourceDiscovery,
    ) -> Result<SourceCatalogStatus, String> {
        if self.key_access.is_some()
            && discovery
                .resolved_base_url
                .as_deref()
                .is_some_and(|url| url.trim_end_matches('/') != self.base_url.trim_end_matches('/'))
        {
            return Err("catalog cannot change a bound credential endpoint".into());
        }
        discovery.apply_catalog(
            &mut self.base_url,
            &mut self.models,
            &mut self.protocol_bindings,
            &mut self.protocol_config,
            &mut self.detected_model_prices,
        );
        self.normalize_and_validate_catalog()?;
        let failure = discovery.catalog_issue();
        let status = if failure.is_some() {
            SourceCatalogStatus::Partial
        } else {
            SourceCatalogStatus::Complete
        };
        self.record_catalog_check(status, failure);
        Ok(status)
    }

    pub(in crate::local_pool) fn record_catalog_failure(
        &mut self,
        error: &zenith_relay_core::Error,
    ) -> SourceCatalogStatus {
        let status = SourceCatalogStatus::Failed;
        self.record_catalog_check(status, Some(SourceCatalogIssue::from_error(error)));
        status
    }

    pub(in crate::local_pool) fn effective_catalog_issue(&self) -> Option<SourceCatalogIssue> {
        // Runtime admission may temporarily supersede the catalog observation.
        match self.last_error.as_deref() {
            Some(error_codes::SOURCE_PROTOCOL_INVALID | error_codes::SOURCE_RUNTIME_INVALID) => {
                None
            }
            legacy => self
                .catalog_issue
                .clone()
                .or_else(|| legacy.and_then(SourceCatalogIssue::from_legacy_summary)),
        }
    }

    fn record_catalog_check(
        &mut self,
        status: SourceCatalogStatus,
        issue: Option<SourceCatalogIssue>,
    ) {
        self.last_test_at = Some(Utc::now().to_rfc3339());
        self.last_test_status = Some(status.test_status().into());
        self.last_error = issue.as_ref().map(|i| i.code.clone());
        self.catalog_issue = issue;
    }
}
