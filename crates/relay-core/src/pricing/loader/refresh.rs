use super::{
    CatalogRefreshOutcome, CatalogStatus, MAX_CATALOG_RESPONSE_BYTES, PricingCacheEnvelope,
    PricingCatalog, PricingCatalogLoader, PricingError, RetainedPricingEnvelope, now_ms,
};
use crate::catalog_io::{self, CatalogIoError};
use reqwest::{StatusCode, header};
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
        self.set_status(CatalogStatus::Updating, None);
        let mut pricing_request = self.client.get(super::super::LITELLM_SOURCE_URL);
        {
            let current_envelope = self
                .envelope
                .read()
                .expect("pricing envelope lock poisoned");
            if let Some(envelope) = current_envelope.as_ref() {
                if let Some(etag) = envelope.etag.as_deref() {
                    pricing_request = pricing_request.header(header::IF_NONE_MATCH, etag);
                }
                if let Some(last_modified) = envelope.last_modified.as_deref() {
                    pricing_request =
                        pricing_request.header(header::IF_MODIFIED_SINCE, last_modified);
                }
            }
        }
        let (pricing_response, permit) =
            match crate::scheduler::refresh::http::management_http_gate()
                .send(
                    &self.client,
                    pricing_request,
                    crate::scheduler::refresh::http::HttpClass::Ordinary,
                )
                .await
            {
                Ok(response_with_permit) => response_with_permit,
                Err(_) => return self.refresh_failed(PricingError::Network),
            };
        if pricing_response.status() == StatusCode::NOT_MODIFIED {
            let refresh_result = self.accept_not_modified(pricing_response.headers());
            drop(permit);
            return refresh_result;
        }
        if pricing_response.status() != StatusCode::OK {
            return self
                .refresh_failed(PricingError::HttpStatus(pricing_response.status().as_u16()));
        }
        let response_headers = pricing_response.headers().clone();
        let pricing_payload =
            match catalog_io::response_json(pricing_response, MAX_CATALOG_RESPONSE_BYTES).await {
                Ok(pricing_payload) => pricing_payload,
                Err(error) => return self.refresh_failed(map_catalog_io_error(error, false)),
            };
        drop(permit);
        self.accept_download(pricing_payload, &response_headers)
    }

    pub(super) fn accept_download(
        &self,
        payload: Value,
        headers: &header::HeaderMap,
    ) -> Result<CatalogRefreshOutcome, PricingError> {
        (|| {
            let mut envelope = PricingCacheEnvelope::from_download(payload, now_ms())?;
            update_validators(&mut envelope, headers);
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
        let current_envelope = self
            .envelope
            .read()
            .expect("pricing envelope lock poisoned")
            .clone();
        let Some(mut refreshed_envelope) = current_envelope else {
            return self.refresh_failed(PricingError::InvalidCache);
        };
        update_validators(&mut refreshed_envelope, headers);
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
        *self
            .envelope
            .write()
            .expect("pricing envelope lock poisoned") = Some(envelope);
        self.set_status(CatalogStatus::Current, None);
        self.record_refresh_success();
        Ok(revision)
    }

    pub(super) fn refresh_failed<T>(&self, error: PricingError) -> Result<T, PricingError> {
        self.record_refresh_failure(now_ms());
        let current_envelope = self
            .envelope
            .read()
            .expect("pricing envelope lock poisoned")
            .clone();
        if let Some(envelope) = current_envelope {
            let mut stale = envelope;
            stale.stale = true;
            let mut catalog = self.snapshot().as_ref().clone();
            catalog.stale = true;
            self.handle.replace(catalog);
            // Persist the marker so a restart does not mistake a catalog that
            // failed its last refresh for a current snapshot. The refresh
            // error remains the primary diagnostic even if this best-effort
            // write also fails.
            let _ = self.store.write_retained(&stale);
            *self
                .envelope
                .write()
                .expect("pricing envelope lock poisoned") = Some(stale);
            self.set_status(CatalogStatus::Stale, Some(error));
        } else {
            self.set_status(CatalogStatus::Error, Some(error));
        }
        // Wake the scheduler only after the retry deadline, stale marker, and
        // externally visible status have been updated as one logical result.
        // Otherwise it could observe the previous schedule and immediately
        // go back to sleep with stale state.
        self.schedule_changed.notify_one();
        Err(error)
    }

    pub(super) fn catalog_for_envelope(
        &self,
        envelope: &PricingCacheEnvelope,
    ) -> Result<PricingCatalog, PricingError> {
        let unchanged = self
            .envelope
            .read()
            .expect("pricing envelope lock poisoned")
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

fn update_validators<P>(envelope: &mut PricingCacheEnvelope<P>, headers: &header::HeaderMap) {
    for (name, saved) in [
        (header::ETAG, &mut envelope.etag),
        (header::LAST_MODIFIED, &mut envelope.last_modified),
    ] {
        if let Some(value) = headers.get(name).and_then(|value| value.to_str().ok()) {
            *saved = Some(value.into());
        }
    }
}
