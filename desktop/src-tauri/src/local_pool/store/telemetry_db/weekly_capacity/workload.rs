use super::super::usage::PRICED_AGGREGATE_WIDTH;
use super::*;
use zenith_relay_core::{
    ApiEquivalentUsage, CatalogPriceResolver, ObservedUsageSums,
    pricing::{PricingCatalog, PricingContext},
};

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Workload {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub models: Vec<String>,
    pub cache_band: u8,
    pub output_band: u8,
}

impl Workload {
    pub(super) fn single_model(&self) -> Option<&str> {
        match self.models.as_slice() {
            [model] => (!model.trim().is_empty()).then_some(model.as_str()),
            [] => {
                // Older stored observations only have the joined profile label.
                // Accept it only when every profile names the same model.
                let mut names = self.label.split(" + ").map(|profile| {
                    profile
                        .split_once(" · ")
                        .map_or(profile, |(model, _)| model)
                });
                let model = names.next().filter(|model| !model.trim().is_empty())?;
                names.all(|name| name == model).then_some(model)
            }
            _ => None,
        }
    }
}

pub(super) struct PricedWorkload {
    pub cost: u64,
    pub workload: Workload,
    pub pricing_coverage_basis_points: u16,
    pub usage_fingerprint: String,
}

pub(super) fn measure(
    connection: &Connection,
    accounts: &[String],
    from_ms: u64,
    to_ms: u64,
    catalog: &PricingCatalog,
    pricing: &PricingContext,
) -> Result<Option<PricedWorkload>> {
    const TOKENS_OFFSET: usize = 4;
    const ROW_COUNT_OFFSET: usize = TOKENS_OFFSET + PRICED_AGGREGATE_WIDTH;
    let sql = format!(
        "SELECT COALESCE(resolved_model, requested_model, ''), {class}, {context},
         COALESCE(effective_reasoning_effort, ''), {columns}, COUNT(*),
         COUNT(CASE WHEN is_image_usage != 0 OR image_usage_json IS NOT NULL THEN 1 END)
         FROM usage_sends WHERE account_id = ?1
         AND created_at >= datetime(?2 / 1000, 'unixepoch') AND created_at <= datetime(?3 / 1000, 'unixepoch')
         GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4",
        class = zenith_relay_core::usage::USAGE_PRICE_CLASS_SQL,
        context = zenith_relay_core::usage::USAGE_CONTEXT_BAND_SQL,
        columns = zenith_relay_core::usage::API_EQUIVALENT_AGGREGATE_SQL,
    );
    let resolver = CatalogPriceResolver::new(catalog, pricing);
    let mut statement = connection.prepare(&sql).map_err(db_error)?;
    let mut profiles = BTreeMap::<String, u64>::new();
    let mut models = std::collections::BTreeSet::new();
    let mut evidence = Sha256::new();
    let (mut cost, mut input, mut cached, mut output) = (0_u64, 0_u64, 0_u64, 0_u64);
    let (mut priced_tokens, mut unpriced_tokens) = (0_u64, 0_u64);
    for account in accounts {
        let rows = statement
            .query_map(params![account, sql_u64(from_ms), sql_u64(to_ms)], |row| {
                let model: String = row.get(0)?;
                let class: String = row.get(1)?;
                let context: String = row.get(2)?;
                let effort: String = row.get(3)?;
                let sums = ObservedUsageSums::from_priced_aggregate(
                    |index| row.get(TOKENS_OFFSET + index),
                    |index| row.get(TOKENS_OFFSET + index),
                )?;
                let usage = ApiEquivalentUsage::from_observed_sums(sums)
                    .with_aggregate_rates(&class, &context);
                let rows: i64 = row.get(ROW_COUNT_OFFSET)?;
                // Image prices do not establish which provider quota was
                // consumed. Reject the whole interval: excluding only image
                // costs would still assign their possible quota use to text.
                let complete = row.get::<_, i64>(ROW_COUNT_OFFSET + 1)? == 0
                    && u64::try_from(rows).is_ok_and(|rows| {
                        [sums.input_samples, sums.cached_samples, sums.output_samples]
                            .into_iter()
                            .all(|samples| samples == rows)
                    });
                Ok((model, class, context, effort, usage, complete, rows))
            })
            .map_err(db_error)?;
        for row in rows {
            let (model, class, context, effort, usage, complete, rows) = row.map_err(db_error)?;
            if !complete || model.is_empty() || usage.cached_input_tokens > usage.input_tokens {
                return Ok(None);
            }
            // Price-independent evidence detects removed or corrected sends on
            // later repricing, even if the coarse workload mix stayed the same.
            if usage.cache_write_30m_tokens.unwrap_or_default() != 0
                || usage.cache_write_12h_tokens.unwrap_or_default() != 0
            {
                // Preserve existing fingerprints for workloads without these writes.
                evidence.update(
                    serde_json::to_vec(&(
                        usage.cache_write_30m_tokens,
                        usage.cache_write_12h_tokens,
                    ))
                    .map_err(json_error)?,
                );
            }
            evidence.update(
                serde_json::to_vec(&(
                    account,
                    &model,
                    &class,
                    &context,
                    &effort,
                    rows,
                    [
                        usage.input_tokens,
                        usage.cached_input_tokens,
                        usage.cache_write_5m_tokens,
                        usage.cache_write_1h_tokens,
                        usage.unknown_cache_write_tokens,
                        usage.output_tokens,
                        usage.total_tokens,
                    ],
                ))
                .map_err(json_error)?,
            );
            let row_input = usage.input_tokens.unwrap_or_default();
            let row_output = usage.output_tokens.unwrap_or_default();
            let tokens = row_input.saturating_add(row_output);
            if tokens == 0 {
                continue;
            }
            let value = resolver.estimate("account", account, Some(&model), usage);
            cost = cost.saturating_add(value.micro_usd);
            priced_tokens = priced_tokens.saturating_add(value.priced_tokens);
            unpriced_tokens = unpriced_tokens.saturating_add(value.unpriced_tokens);
            input = input.saturating_add(row_input);
            cached = cached.saturating_add(usage.cached_input_tokens.unwrap_or_default());
            output = output.saturating_add(row_output);
            models.insert(model.clone());
            // Keep joint model/tier/context/reasoning proportions, not just a
            // model name. Coarse token-mix bands reduce false policy-change signals.
            let profile = profiles
                .entry(format!("{model} · {class} · {context} · {effort}"))
                .or_default();
            *profile = profile.saturating_add(tokens);
        }
    }
    let total = input.saturating_add(output);
    let coverage_total = u128::from(priced_tokens) + u128::from(unpriced_tokens);
    let pricing_coverage_basis_points = (u128::from(priced_tokens) * 10_000)
        .checked_div(coverage_total)
        .unwrap_or_default() as u16;
    if cost == 0
        || total == 0
        || profiles.is_empty()
        || profiles.len() > 8
        || pricing_coverage_basis_points < 8_000
    {
        return Ok(None);
    }
    let band = |part: u64, whole: u64, size: u64| -> u8 {
        if whole == 0 {
            return 0;
        }
        ((u128::from(part) * 100 / u128::from(whole)).min(99) as u64 / size * size) as u8
    };
    let cache_band = band(cached, input, 25);
    let output_band = band(output, total, 10);
    let mix = profiles
        .iter()
        .map(|(profile, tokens)| format!("{profile}:{}", band(*tokens, total, 10)))
        .collect::<Vec<_>>()
        .join("|");
    let key = fingerprint(&format!("{mix}|cache:{cache_band}|output:{output_band}"));
    let label = profiles.keys().cloned().collect::<Vec<_>>().join(" + ");
    Ok(Some(PricedWorkload {
        cost,
        workload: Workload {
            key,
            label,
            models: models.into_iter().collect(),
            cache_band,
            output_band,
        },
        pricing_coverage_basis_points,
        usage_fingerprint: hex::encode(evidence.finalize()),
    }))
}
