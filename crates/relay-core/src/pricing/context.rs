use super::{PriceEvidence, PricingCatalog, ResolvedPrice, SourcePricingMetadata, TokenPrice};
use crate::{ApiModelPriceOverride, model_id_key};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::BTreeMap;

/// Immutable, storage-neutral context used by usage and snapshot builders.
/// Candidate keys are the redacted ids used by the host storage layer, so the
/// context never needs secrets or raw account identities.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingContext {
    pub account_provider_families: BTreeMap<String, String>,
    pub source_metadata: BTreeMap<String, SourcePricingMetadata>,
    pub source_evidence: BTreeMap<String, BTreeMap<String, PriceEvidence>>,
    /// Legacy/global manual source overrides. They remain source-only and are
    /// never consulted for account candidates.
    #[serde(default)]
    pub global_manual_prices: BTreeMap<String, TokenPrice>,
}

impl PricingContext {
    pub fn from_global_manual_prices(prices: &BTreeMap<String, ApiModelPriceOverride>) -> Self {
        Self {
            global_manual_prices: prices
                .iter()
                .map(|(model, price)| (model_id_key(model), (*price).into()))
                .collect(),
            ..Self::default()
        }
    }

    /// Index a source's prices by model without merging discovered and manual rates.
    pub fn insert_source_model_prices(
        &mut self,
        source_id: String,
        detected: &BTreeMap<String, ApiModelPriceOverride>,
        manual: &BTreeMap<String, ApiModelPriceOverride>,
    ) {
        let mut evidence = BTreeMap::<String, PriceEvidence>::new();
        for (model, price) in detected {
            evidence.entry(model_id_key(model)).or_default().provider = Some((*price).into());
        }
        for (model, price) in manual {
            evidence.entry(model_id_key(model)).or_default().manual = Some((*price).into());
        }
        self.source_evidence.insert(source_id, evidence);
    }

    fn account_family(&self, id: &str) -> &str {
        candidate_entry(&self.account_provider_families, id).map_or("openai", String::as_str)
    }

    pub fn candidate_image_price(
        &self,
        catalog: &PricingCatalog,
        kind: &str,
        id: &str,
        model: &str,
    ) -> (Option<super::ImageModelPrice>, super::PriceSource) {
        if kind.eq_ignore_ascii_case("account") {
            return catalog.resolve_image(model, true, None, Some(self.account_family(id)));
        }
        let metadata = candidate_entry(&self.source_metadata, source_context_id(id));
        catalog.resolve_image(
            model,
            false,
            metadata.and_then(|value| value.pricing_provider.as_deref()),
            metadata.and_then(|value| value.official_provider_family.as_deref()),
        )
    }

    pub fn candidate_price(
        &self,
        catalog: &PricingCatalog,
        candidate_kind: &str,
        candidate_id: &str,
        model: Option<&str>,
    ) -> ResolvedPrice {
        let Some(model) = crate::omit_blank(model) else {
            return ResolvedPrice::unpriced(catalog.metadata());
        };
        // Token-only aggregates do not carry the text/image/cache modality
        // split. Applying a text input rate would invent an image valuation.
        if crate::runtime::is_image_model_id(model) || catalog.is_image_generation(model) {
            return ResolvedPrice::unpriced(catalog.metadata());
        }
        if candidate_kind.eq_ignore_ascii_case("account") {
            return catalog.resolve_account(model, Some(self.account_family(candidate_id)));
        }
        let context_id = if candidate_kind.eq_ignore_ascii_case("source") {
            source_context_id(candidate_id)
        } else {
            candidate_id
        };
        let model_key = model_id_key(model);
        let evidence = candidate_entry(&self.source_evidence, context_id)
            .and_then(|prices| prices.get(&model_key));
        let metadata = candidate_entry(&self.source_metadata, context_id);
        let mut resolved = catalog.resolve_source(
            model,
            metadata.and_then(|source_metadata| source_metadata.pricing_provider.as_deref()),
            metadata
                .and_then(|source_metadata| source_metadata.official_provider_family.as_deref()),
            evidence.and_then(|price_evidence| price_evidence.provider),
            evidence
                .and_then(|price_evidence| price_evidence.manual)
                .or_else(|| self.global_manual_prices.get(&model_key).copied()),
        );
        let cache_write_allowed = metadata
            .is_some_and(|source_metadata| source_metadata.cache_write_models.contains(&model_key));
        if !cache_write_allowed && let Some(quote) = resolved.quote.as_mut() {
            *quote = quote.clear_messages_cache_writes();
        }
        resolved
    }

    /// A deterministic key for host-side derived caches.  The catalog
    /// revision is included first; changing any explicit source/account
    /// evidence also invalidates the result without touching usage rows.
    pub fn revision_key(&self, catalog: &PricingCatalog) -> String {
        let encoded = serde_json::to_vec(self).unwrap_or_default();
        let mut bytes = catalog.revision.clone().unwrap_or_default().into_bytes();
        bytes.push(0);
        bytes.extend_from_slice(&encoded);
        let digest = sha2::Sha256::digest(bytes);
        format!(
            "{}:{}",
            catalog.revision.as_deref().unwrap_or("unloaded"),
            hex::encode(digest)
        )
    }
}

fn candidate_entry<'a, T>(entries: &'a BTreeMap<String, T>, id: &str) -> Option<&'a T> {
    entries
        .get(id)
        .or_else(|| entries.get(&super::normalize(id)))
}

fn source_context_id(candidate_id: &str) -> &str {
    let Some((source_id, suffix)) = candidate_id.rsplit_once("::") else {
        return candidate_id;
    };
    let known_route = suffix == "bridge"
        || crate::WireApi::ALL_NATIVE.iter().any(|client| {
            crate::WireApi::ALL_NATIVE.iter().any(|upstream| {
                crate::SourceAdapter::between(*client, *upstream)
                    .is_some_and(|adapter| adapter.route_suffix(*client) == suffix)
            })
        });
    if known_route { source_id } else { candidate_id }
}
