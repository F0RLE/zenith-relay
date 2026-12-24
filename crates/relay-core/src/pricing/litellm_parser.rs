use super::context_band::UsageContextBand;
use super::decimal::{usd_per_request_to_micro_usd, usd_per_token_to_micro_usd_per_million};
use super::{
    CatalogEntry, ImageModelPrice, LongContextRates, MAX_MODEL_PRICE_MICRO_USD_PER_MILLION,
    PricingError, TokenPrice, TokenRateSet,
};
use serde_json::Value;

pub(super) fn parse_entry(
    model_id: &str,
    pricing_value: &Value,
) -> Result<Option<CatalogEntry>, PricingError> {
    let pricing_record = pricing_value
        .as_object()
        .ok_or(PricingError::InvalidRecord)?;
    let provider = pricing_record
        .get("litellm_provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|provider_name| !provider_name.is_empty())
        .map(str::to_ascii_lowercase);
    let token = parse_token_price(pricing_record, provider.as_deref())?;
    let image = parse_image_price(pricing_record)?;
    let request_micro_usd = optional_micro_request(pricing_record)?;
    // A request/image tariff with placeholder zero token fields is not a free
    // text model. Explicit zero components on token-priced models remain valid.
    let token = token.filter(|quote| {
        quote.input != 0 || quote.output != 0 || (image.is_none() && request_micro_usd.is_none())
    });
    if token.is_none() && image.is_none() && request_micro_usd.is_none() {
        return Ok(None);
    }
    if let Some(request_micro_usd) = request_micro_usd
        && token.is_none()
        && image.is_none()
    {
        return Ok(Some(CatalogEntry::request_priced(
            model_id.to_string(),
            provider,
            request_micro_usd,
        )));
    }
    Ok(Some(CatalogEntry {
        model_id: model_id.to_string(),
        provider,
        token: token.map(Into::into),
        image,
        image_generation: matches!(
            pricing_record.get("mode").and_then(Value::as_str),
            Some("image_generation")
        ),
        request_micro_usd,
    }))
}

fn parse_token_price(
    pricing_record: &serde_json::Map<String, Value>,
    provider: Option<&str>,
) -> Result<Option<TokenPrice>, PricingError> {
    let input_price = optional_token(pricing_record, "input_cost_per_token")?;
    let output_price = optional_token(pricing_record, "output_cost_per_token")?;
    let Some((input, output)) = input_price.zip(output_price) else {
        return Ok(None);
    };
    let rates = RateParser {
        record: pricing_record,
        messages: matches!(provider, Some("anthropic" | "vertex_ai-anthropic_models")),
        responses: matches!(provider, Some("openai" | "azure" | "azure_ai"))
            && optional_token(pricing_record, "cache_creation_input_token_cost_above_12hr")?
                .is_some(),
    };
    let standard = rates.read_set("", "", Some((input, output)))?;
    let mut quote = TokenPrice {
        input,
        cache_read: standard.cache_read,
        cache_write_5m: standard.cache_write_5m,
        cache_write_1h: standard.cache_write_1h,
        cache_write_30m: standard.cache_write_30m,
        cache_write_12h: standard.cache_write_12h,
        cache_write: standard.cache_write,
        output,
        ..TokenPrice::default()
    };
    let schedules = quote.extra_schedules_mut();
    for (tier, target) in schedules.tiers {
        *target = rates.read_set("", tier, None)?;
    }
    for schedule in schedules.contexts.into_iter().rev() {
        *schedule.rates = rates.long_context(schedule.band)?;
    }
    Ok(Some(quote))
}

struct RateParser<'a> {
    record: &'a serde_json::Map<String, Value>,
    messages: bool,
    responses: bool,
}

impl RateParser<'_> {
    fn long_context(&self, band: UsageContextBand) -> Result<LongContextRates, PricingError> {
        let context = format!("_{}_tokens", band.as_label());
        Ok(LongContextRates {
            inclusive: false,
            standard: self.read_set(&context, "", None)?,
            flex: self.read_set(&context, "flex", None)?,
            priority: self.read_set(&context, "priority", None)?,
            ultrafast: self.read_set(&context, "ultrafast", None)?,
        })
    }

    fn read_set(
        &self,
        context: &str,
        tier: &str,
        base_io: Option<(u64, u64)>,
    ) -> Result<TokenRateSet, PricingError> {
        let tier_separator = if tier.is_empty() { "" } else { "_" };
        let read_rate = |field: &str| {
            if context.is_empty() && tier.is_empty() {
                optional_token(self.record, field)
            } else {
                optional_token(
                    self.record,
                    &format!("{field}{context}{tier_separator}{tier}"),
                )
            }
        };
        let input = match base_io {
            Some((input, _)) => Some(input),
            None => read_rate("input_cost_per_token")?,
        };
        let cache_read = read_rate("cache_read_input_token_cost")?;
        let untagged_write = read_rate("cache_creation_input_token_cost")?;
        let cache_write_1h = read_rate("cache_creation_input_token_cost_above_1hr")?;
        let cache_write_12h = read_rate("cache_creation_input_token_cost_above_12hr")?;
        let output = match base_io {
            Some((_, output)) => Some(output),
            None => read_rate("output_cost_per_token")?,
        };
        // The base creation field has a window only under a known source contract.
        // Never multiply a base rate to manufacture the longer window.
        let (cache_write_5m, cache_write_30m, cache_write) = match (self.messages, self.responses) {
            (true, _) => (untagged_write, None, None),
            (_, true) => (None, untagged_write, None),
            _ => (None, None, untagged_write),
        };
        Ok(TokenRateSet {
            input,
            cache_read,
            cache_write_5m,
            cache_write_1h,
            cache_write_30m,
            cache_write_12h,
            cache_write,
            output,
        })
    }
}

fn parse_image_price(
    pricing_record: &serde_json::Map<String, Value>,
) -> Result<Option<ImageModelPrice>, PricingError> {
    let output_per_image = optional_request(pricing_record, "output_cost_per_image")?;
    let input_per_image = optional_request(pricing_record, "input_cost_per_image")?;
    let input_per_image_token = optional_token(pricing_record, "input_cost_per_image_token")?;
    let output_per_image_token = optional_token(pricing_record, "output_cost_per_image_token")?;
    if output_per_image.is_none()
        && input_per_image.is_none()
        && input_per_image_token.is_none()
        && output_per_image_token.is_none()
    {
        return Ok(None);
    }
    Ok(Some(ImageModelPrice {
        input_micro_usd_per_image: input_per_image,
        output_micro_usd_per_image: output_per_image,
        input_micro_usd_per_image_token: input_per_image_token,
        output_micro_usd_per_image_token: output_per_image_token,
        cached_image_micro_usd_per_million: optional_token(
            pricing_record,
            "cache_read_input_image_token_cost",
        )?,
        input_text_micro_usd_per_million: optional_token(pricing_record, "input_cost_per_token")?,
        cached_text_micro_usd_per_million: optional_token(
            pricing_record,
            "cache_read_input_token_cost",
        )?,
        output_text_micro_usd_per_million: optional_token(pricing_record, "output_cost_per_token")?,
    }))
}

fn optional_token(
    pricing_record: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, PricingError> {
    bounded_price(
        pricing_record.get(key),
        usd_per_token_to_micro_usd_per_million,
    )
}

fn optional_request(
    pricing_record: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, PricingError> {
    bounded_price(pricing_record.get(key), usd_per_request_to_micro_usd)
}

fn optional_micro_request(
    pricing_record: &serde_json::Map<String, Value>,
) -> Result<Option<u64>, PricingError> {
    let raw_request_price = [
        "input_cost_per_request",
        "output_cost_per_request",
        "cost_per_request",
        "request_cost_per_request",
    ]
    .iter()
    .find_map(|key| pricing_record.get(*key));
    bounded_price(raw_request_price, usd_per_request_to_micro_usd)
}

fn bounded_price(
    value: Option<&Value>,
    convert: fn(&Value) -> Result<u64, PricingError>,
) -> Result<Option<u64>, PricingError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let price = convert(value)?;
    (price <= MAX_MODEL_PRICE_MICRO_USD_PER_MILLION)
        .then_some(Some(price))
        .ok_or(PricingError::Overflow)
}

#[cfg(test)]
mod tests;
