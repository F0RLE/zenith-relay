use super::catalog::validate_litellm_payload;
use super::compact_price::CompactTokenPrice;
use super::{ImageModelPrice, ImageRequestPrice, TokenPrice};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
};

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct CatalogEntry {
    pub model_id: String,
    pub provider: Option<String>,
    pub(super) token: Option<CompactTokenPrice>,
    pub image: Option<ImageModelPrice>,
    pub image_generation: bool,
    pub request_micro_usd: Option<u64>,
}

impl CatalogEntry {
    /// Returns the full token tariff, if published.
    pub fn token_price(&self) -> Option<TokenPrice> {
        self.token.as_ref().map(CompactTokenPrice::quote)
    }

    pub(super) fn request_priced(
        model_id: String,
        provider: Option<String>,
        request_micro_usd: u64,
    ) -> Self {
        Self {
            model_id,
            provider,
            token: None,
            image: None,
            image_generation: false,
            request_micro_usd: Some(request_micro_usd),
        }
    }

    /// Model ids are aliases in the LiteLLM document. When deciding whether
    /// two aliases can share an index entry, compare only their pricing
    /// identity; the spelling of the id itself is expected to differ.
    pub(super) fn equivalent_pricing(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.token == other.token
            && self.image == other.image
            && self.image_generation == other.image_generation
            && self.request_micro_usd == other.request_micro_usd
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PricingCatalog {
    pub revision: Option<String>,
    pub fetched_at_ms: Option<u64>,
    pub stale: bool,
    pub entries: Arc<BTreeMap<String, CatalogEntry>>,
    pub conflicts: Arc<BTreeSet<String>>,
    pub(super) unique: Arc<BTreeMap<String, String>>,
    pub(super) lookup: Arc<super::lookup::CatalogLookup>,
}

impl PricingCatalog {
    pub fn empty() -> Self {
        Self {
            revision: None,
            fetched_at_ms: None,
            stale: false,
            entries: Arc::default(),
            conflicts: Arc::default(),
            unique: Arc::default(),
            lookup: Default::default(),
        }
    }

    pub fn from_litellm_json(json_text: &str) -> Result<Self, PricingError> {
        let catalog_payload =
            serde_json::from_str(json_text).map_err(|_| PricingError::InvalidCatalog)?;
        Self::from_litellm_payload(&catalog_payload, None, None, false)
    }

    pub fn from_litellm_payload(
        pricing_payload: &Value,
        revision: Option<String>,
        fetched_at_ms: Option<u64>,
        stale: bool,
    ) -> Result<Self, PricingError> {
        Ok(Self::from_records(
            validate_litellm_payload(pricing_payload)?,
            revision,
            fetched_at_ms,
            stale,
        ))
    }

    /// Build from a payload already checked for record count and model IDs.
    pub(super) fn from_records(
        pricing_records: &Map<String, Value>,
        revision: Option<String>,
        fetched_at_ms: Option<u64>,
        stale: bool,
    ) -> Self {
        // Bulk-build the immutable tree so its spare slots do not retain many
        // large rate schedules. Temporary positions preserve source alias order.
        let mut catalog_entries = Vec::<(String, CatalogEntry)>::new();
        let mut unique = BTreeMap::<String, usize>::new();
        let mut conflicts = BTreeSet::<String>::new();
        for (model_id, pricing_value) in pricing_records {
            // LiteLLM is an external, evolving catalog. One malformed record
            // must not discard every valid model in the snapshot.
            let Some(pricing_entry) =
                (match super::litellm_parser::parse_entry(model_id, pricing_value) {
                    Ok(pricing_entry) => pricing_entry,
                    Err(_) => continue,
                })
            else {
                continue;
            };
            let key = super::normalize(model_id);
            if let Some(&index) = unique.get(&key) {
                let existing = &catalog_entries[index].1;
                if !existing.equivalent_pricing(&pricing_entry) {
                    conflicts.insert(key.clone());
                    unique.remove(&key);
                }
            } else if !conflicts.contains(&key) {
                unique.insert(key.clone(), catalog_entries.len());
            }
            catalog_entries.push((model_id.clone(), pricing_entry));
        }
        let unique = unique
            .into_iter()
            .map(|(alias, index)| (alias, catalog_entries[index].0.clone()))
            .collect();
        let catalog_entries = catalog_entries.into_iter().collect();
        let lookup = super::lookup::CatalogLookup::build(&catalog_entries, &conflicts);
        Self {
            revision,
            fetched_at_ms,
            stale,
            entries: Arc::new(catalog_entries),
            conflicts: Arc::new(conflicts),
            unique: Arc::new(unique),
            lookup: Arc::new(lookup),
        }
    }

    /// Projects LiteLLM image fields into request-level rows. LiteLLM often
    /// publishes one generic image tariff without quality/size dimensions;
    /// those dimensions are represented as `default` rather than guessed.
    pub fn image_request_prices(&self, model: &str) -> Vec<ImageRequestPrice> {
        let Some(image) = self.lookup.image(model) else {
            return Vec::new();
        };
        let mut rows = Vec::with_capacity(2);
        if let Some(price) = image.output_micro_usd_per_image {
            rows.push(ImageRequestPrice {
                operation: "generation".to_string(),
                quality: "default".to_string(),
                size: "default".to_string(),
                micro_usd: price,
            });
        }
        if let Some(price) = image.input_micro_usd_per_image {
            rows.push(ImageRequestPrice {
                operation: "edit".to_string(),
                quality: "default".to_string(),
                size: "default".to_string(),
                micro_usd: price,
            });
        }
        rows
    }

    /// Returns a token quote for an explicitly declared official provider
    /// family. This helper keeps account/image callers from reaching into the
    /// resolver's matching internals.
    pub fn official_token_price(&self, model: &str, provider_family: &str) -> Option<TokenPrice> {
        self.resolve_account(model, Some(provider_family)).quote
    }

    pub fn handle(self) -> PricingCatalogHandle {
        PricingCatalogHandle::new(self)
    }
}

#[derive(Clone, Debug)]
pub struct PricingCatalogHandle {
    active_catalog: Arc<RwLock<Arc<PricingCatalog>>>,
}

impl PricingCatalogHandle {
    pub fn new(catalog: PricingCatalog) -> Self {
        Self {
            active_catalog: Arc::new(RwLock::new(Arc::new(catalog))),
        }
    }

    pub fn snapshot(&self) -> Arc<PricingCatalog> {
        self.active_catalog
            .read()
            .expect("pricing catalog lock poisoned")
            .clone()
    }

    pub fn replace(&self, catalog: PricingCatalog) {
        *self
            .active_catalog
            .write()
            .expect("pricing catalog lock poisoned") = Arc::new(catalog);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PricingError {
    InvalidAmount,
    Overflow,
    InvalidRecord,
    InvalidCatalog,
    InvalidCache,
    CacheTooLarge,
    Io,
    Network,
    HttpStatus(u16),
}

impl std::fmt::Display for PricingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidAmount => "pricing amount is invalid",
            Self::Overflow => "pricing amount overflows supported range",
            Self::InvalidRecord => "LiteLLM pricing record is invalid",
            Self::InvalidCatalog => "LiteLLM pricing catalog is invalid",
            Self::InvalidCache => "pricing cache is invalid",
            Self::CacheTooLarge => "pricing cache exceeds safety limits",
            Self::Io => "pricing cache I/O failed",
            Self::Network => "pricing catalog refresh failed",
            Self::HttpStatus(status) => {
                return write!(formatter, "pricing catalog returned HTTP {status}");
            }
        })
    }
}

impl std::error::Error for PricingError {}
