use super::refresh::map_catalog_io_error;
use super::{
    MAX_CATALOG_RESPONSE_BYTES, PricingCacheEnvelope, PricingCatalog, PricingError,
    RetainedPricingEnvelope,
};
use crate::catalog_io;
use std::path::{Path, PathBuf};

/// Small synchronous persistence boundary shared by the desktop and server
/// loaders. It never parses untrusted data without validating the complete
/// envelope first and replaces the target only after the temporary file is
/// flushed successfully.
#[derive(Clone, Debug)]
pub struct PricingCacheStore {
    path: PathBuf,
}

impl PricingCacheStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self) -> Result<Option<PricingCacheEnvelope>, PricingError> {
        self.read_envelope()?
            .map(|envelope| {
                envelope.validate()?;
                Ok(envelope)
            })
            .transpose()
    }

    pub fn read_catalog(
        &self,
    ) -> Result<Option<(PricingCacheEnvelope, PricingCatalog)>, PricingError> {
        self.read_envelope()?
            .map(|envelope| envelope.catalog().map(|catalog| (envelope, catalog)))
            .transpose()
    }

    fn read_envelope(&self) -> Result<Option<PricingCacheEnvelope>, PricingError> {
        catalog_io::read_json::<_, MAX_CATALOG_RESPONSE_BYTES>(&self.path)
            .map_err(|error| map_catalog_io_error(error, true))
    }

    /// The source payload was validated before compaction and is immutable.
    /// Validate changed freshness/HTTP headers without rebuilding its JSON tree.
    pub(super) fn write_retained(
        &self,
        envelope: &RetainedPricingEnvelope,
    ) -> Result<bool, PricingError> {
        envelope.validate_header()?;
        self.write_envelope(envelope)
    }

    pub fn write(&self, envelope: &PricingCacheEnvelope) -> Result<(), PricingError> {
        self.write_if_changed(envelope).map(|_| ())
    }

    /// Persist an envelope only when its serialized value changed.  A refresh
    /// can legitimately keep the same payload while changing validators or
    /// freshness metadata, so equality is checked on the complete validated
    /// envelope rather than on the payload hash alone.
    pub fn write_if_changed(&self, envelope: &PricingCacheEnvelope) -> Result<bool, PricingError> {
        envelope.validate()?;
        self.write_envelope(envelope)
    }

    fn write_envelope<P: serde::Serialize>(
        &self,
        envelope: &PricingCacheEnvelope<P>,
    ) -> Result<bool, PricingError> {
        catalog_io::write_json_if_changed(&self.path, envelope, MAX_CATALOG_RESPONSE_BYTES)
            .map_err(|error| map_catalog_io_error(error, true))
    }
}
