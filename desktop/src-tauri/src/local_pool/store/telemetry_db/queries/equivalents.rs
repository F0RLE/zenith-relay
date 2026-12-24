use super::super::*;
#[cfg(test)]
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

impl TelemetryDb {
    #[cfg(test)]
    pub fn api_equivalents(&self) -> Result<UsageEquivalents> {
        self.api_equivalents_with_price_overrides(&BTreeMap::new(), &BTreeMap::new())
    }

    #[cfg(test)]
    pub fn api_equivalents_with_price_overrides(
        &self,
        price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
        source_price_overrides: &SourcePriceOverrides,
    ) -> Result<UsageEquivalents> {
        let catalog = test_pricing_catalog();
        let context = test_pricing_context(price_overrides, source_price_overrides);
        let resolver = CatalogPriceResolver::new(&catalog, &context);
        self.api_equivalents_with_resolver(&resolver)
    }

    pub fn api_equivalents_with_pricing(
        &self,
        catalog: &PricingCatalog,
        context: &PricingContext,
    ) -> Result<UsageEquivalents> {
        let resolver = CatalogPriceResolver::new(catalog, context);
        self.api_equivalents_with_resolver(&resolver)
    }

    fn api_equivalents_with_resolver(
        &self,
        resolver: &CatalogPriceResolver<'_>,
    ) -> Result<UsageEquivalents> {
        let usage_revision = self.usage_revision.load(Ordering::Acquire);
        let pricing_revision = resolver.revision_key().to_string();
        if let Some(cached) = self
            .api_equivalent_cache
            .lock()
            .map_err(lock_error)?
            .as_ref()
            .filter(|cached| {
                cached.usage_revision == usage_revision
                    && cached.pricing_revision == pricing_revision
            })
        {
            return Ok(cached.equivalents.clone());
        }
        let connection = self.lock_snapshot_connection()?;
        let equivalents = usage::candidate_rollup_equivalents(&connection, resolver)?;
        drop(connection);
        if self.usage_revision.load(Ordering::Acquire) == usage_revision {
            self.api_equivalent_cache
                .lock()
                .map_err(lock_error)?
                .replace(CachedUsageEquivalents {
                    usage_revision,
                    pricing_revision,
                    equivalents: equivalents.clone(),
                });
        }
        Ok(equivalents)
    }
}
