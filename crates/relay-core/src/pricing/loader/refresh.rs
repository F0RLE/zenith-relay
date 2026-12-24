use super::{
    CatalogRefreshOutcome, CatalogStatus, MAX_CATALOG_RESPONSE_BYTES, PricingCacheEnvelope,
    PricingCatalog, PricingCatalogLoader, PricingError, PricingRefreshState, RefreshSchedule,
    RetainedPricingEnvelope, http, now_ms,
};
use crate::catalog_io::CatalogIoError;
use reqwest::header;
use serde_json::Value;

impl PricingCatalogLoader {
    pub async fn refresh(&self, force: bool) -> Result<CatalogRefreshOutcome, PricingError> {
        if !force && !self.refresh_due(now_ms()) {
            return Ok(CatalogRefreshOutcome::Skipped);
        }
        let _guard = self.refresh_lock.lock().await;
        if !force && !self.refresh_due(now_ms()) {
            return Ok(CatalogRefreshOutcome::Skipped);
        }
        let request = {
            let mut state = self.state.write().expect("pricing state lock poisoned");
            state.status = CatalogStatus::Updating;
            state.last_error = None;
            let cached = state.envelope.as_ref();
            http::conditional_get(
                &self.client,
                super::super::LITELLM_SOURCE_URL,
                cached.and_then(|envelope| envelope.etag.as_deref()),
                cached.and_then(|envelope| envelope.last_modified.as_deref()),
            )
        };
        match http::download(&self.client, request, MAX_CATALOG_RESPONSE_BYTES).await {
            Ok((Some(payload), headers)) => self.accept_download(payload, &headers),
            Ok((None, headers)) => self.accept_not_modified(&headers),
            Err(http::DownloadError::Io(error)) => {
                self.refresh_failed(map_catalog_io_error(error, false))
            }
            Err(http::DownloadError::HttpStatus(status)) => {
                self.refresh_failed(PricingError::HttpStatus(status))
            }
            Err(http::DownloadError::InvalidEncoding) => {
                self.refresh_failed(PricingError::InvalidCatalog)
            }
        }
    }

    pub(super) fn accept_download(
        &self,
        payload: Value,
        headers: &header::HeaderMap,
    ) -> Result<CatalogRefreshOutcome, PricingError> {
        (|| {
            let mut envelope = PricingCacheEnvelope::from_download(payload, now_ms())?;
            http::update_validators(headers, &mut envelope.etag, &mut envelope.last_modified);
            let catalog = self.catalog_for_envelope(&envelope)?;
            self.publish_refresh(envelope.into_compact()?, catalog)
        })()
        .map(|revision| CatalogRefreshOutcome::Updated { revision })
        .or_else(|error| self.refresh_failed(error))
    }

    pub(super) fn accept_not_modified(
        &self,
        headers: &header::HeaderMap,
    ) -> Result<CatalogRefreshOutcome, PricingError> {
        let Some(mut refreshed_envelope) = self.cached_envelope() else {
            return self.refresh_failed(PricingError::InvalidCache);
        };
        http::update_validators(
            headers,
            &mut refreshed_envelope.etag,
            &mut refreshed_envelope.last_modified,
        );
        refreshed_envelope.fetched_at_ms = now_ms();
        refreshed_envelope.stale = false;
        let mut catalog = self.snapshot().as_ref().clone();
        catalog.fetched_at_ms = Some(refreshed_envelope.fetched_at_ms);
        catalog.stale = false;
        self.publish_refresh(refreshed_envelope, catalog)
            .map(|revision| CatalogRefreshOutcome::NotModified { revision })
            .or_else(|error| self.refresh_failed(error))
    }

    fn publish_refresh(
        &self,
        envelope: RetainedPricingEnvelope,
        catalog: PricingCatalog,
    ) -> Result<String, PricingError> {
        self.store.write_retained(&envelope)?;
        self.handle.replace(catalog);
        let revision = envelope.revision.clone();
        *self.state.write().expect("pricing state lock poisoned") = PricingRefreshState {
            envelope: Some(envelope),
            status: CatalogStatus::Current,
            last_error: None,
            schedule: RefreshSchedule::Scheduled,
        };
        self.schedule_changed.notify_one();
        Ok(revision)
    }

    pub(super) fn refresh_failed<T>(&self, error: PricingError) -> Result<T, PricingError> {
        let failed_at_ms = now_ms();
        let envelope = self.cached_envelope().map(|mut envelope| {
            envelope.stale = true;
            let mut catalog = self.snapshot().as_ref().clone();
            catalog.stale = true;
            self.handle.replace(catalog);
            // Persist the marker so a restart does not mistake a catalog that
            // failed its last refresh for a current snapshot. The refresh
            // error remains the primary diagnostic even if this best-effort
            // write also fails.
            let _ = self.store.write_retained(&envelope);
            envelope
        });
        {
            let mut state = self.state.write().expect("pricing state lock poisoned");
            state.status = if envelope.is_some() {
                CatalogStatus::Stale
            } else {
                CatalogStatus::Error
            };
            state.last_error = Some(error);
            state.envelope = envelope;
            state.schedule.record_failure(failed_at_ms);
        }
        self.schedule_changed.notify_one();
        Err(error)
    }

    pub(super) fn catalog_for_envelope(
        &self,
        envelope: &PricingCacheEnvelope,
    ) -> Result<PricingCatalog, PricingError> {
        let unchanged = self
            .state
            .read()
            .expect("pricing state lock poisoned")
            .envelope
            .as_ref()
            .is_some_and(|current| current.payload_sha256 == envelope.payload_sha256);
        if unchanged {
            let mut catalog = self.snapshot().as_ref().clone();
            catalog.revision = Some(envelope.revision.clone());
            catalog.fetched_at_ms = Some(envelope.fetched_at_ms);
            catalog.stale = envelope.stale;
            Ok(catalog)
        } else {
            PricingCatalog::from_litellm_payload(
                &envelope.payload,
                Some(envelope.revision.clone()),
                Some(envelope.fetched_at_ms),
                envelope.stale,
            )
        }
    }
}

pub(super) fn map_catalog_io_error(error: CatalogIoError, cache: bool) -> PricingError {
    match error {
        CatalogIoError::TooLarge => PricingError::CacheTooLarge,
        CatalogIoError::Io => PricingError::Io,
        CatalogIoError::Network => PricingError::Network,
        CatalogIoError::InvalidJson if cache => PricingError::InvalidCache,
        CatalogIoError::InvalidJson => PricingError::InvalidCatalog,
    }
}
