use super::*;
use zenith_relay_core::usage::{ImagePriceComponent, image_price_components};
use zenith_relay_core::{ApiEquivalentUsage, CatalogPriceResolver, pricing::PriceSource};

fn json_error(_: serde_json::Error) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Io, "invalid image pricing component")
}

pub(super) fn apply_delta(
    transaction: &rusqlite::Transaction<'_>,
    kind: &str,
    member: &str,
    model: &str,
    parts: &[ImagePriceComponent],
    multiplier: i64,
) -> Result<()> {
    for part in parts {
        let component = serde_json::to_string(&part.kind).map_err(json_error)?;
        transaction.execute(
            "INSERT INTO usage_image_price_rollups(candidate_kind, candidate_id, model, component,
             price_model, price_class, context_band, tokens, images)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(candidate_kind,candidate_id,model,component,price_model,price_class,context_band)
             DO UPDATE SET tokens=tokens+excluded.tokens, images=images+excluded.images",
            params![kind, member, model, component, part.model, part.price_class, part.context_band,
                sql_u64(part.tokens) * multiplier, sql_u64(part.images) * multiplier],
        ).map_err(db_error)?;
    }
    Ok(())
}

pub(super) struct ImageEstimate {
    pub kind: String,
    pub member: String,
    pub model: String,
    pub value: ApiEquivalentSummary,
    pub source: PriceSource,
}

#[derive(Default)]
pub(super) struct RetainedImageEstimates {
    pub period: Vec<ImageEstimate>,
    pub buckets: HashMap<u64, ApiEquivalentSummary>,
}

/// Scalar rollups retain the complete token denominator; these priced subsets
/// replace unpriced coverage, rather than adding a second copy of those tokens.
pub(super) fn add_priced(target: &mut ApiEquivalentSummary, value: ApiEquivalentSummary) {
    target.micro_usd = target.micro_usd.saturating_add(value.micro_usd);
    target.priced_tokens = target.priced_tokens.saturating_add(value.priced_tokens);
    target.unpriced_tokens = target.unpriced_tokens.saturating_sub(value.priced_tokens);
}

pub(super) fn retained_image_rows_sql(filter: &usage::UsageFilter) -> String {
    use usage::CANDIDATE_USAGE_KEYS_SQL;

    // The usage index covers the modality flag and scalar columns. A separate
    // rowid lookup keeps the JSON out of that scan and reads it only for matches.
    let columns = |table: &str| {
        format!(
            "created_at, account_id, source_id, resolved_model, requested_model,
             input_tokens, output_tokens, total_tokens, applied_service_tier,
             (SELECT image_usage_json FROM {table} AS payload
              WHERE payload.rowid = {table}.rowid) AS image_usage_json"
        )
    };
    let projection = super::usage::send_projection_with_columns(
        &columns("request_attempts"),
        &columns("request_logs"),
        &filter.where_with("is_image_usage = 1"),
        None,
    );
    format!(
        "SELECT {CANDIDATE_USAGE_KEYS_SQL},
         input_tokens,output_tokens,total_tokens,applied_service_tier,image_usage_json,
         unixepoch(created_at)*1000 FROM ({projection})"
    )
}

pub(super) fn visit_rollup_estimates(
    connection: &Connection,
    resolver: &CatalogPriceResolver<'_>,
    mut visit: impl FnMut(ImageEstimate),
) -> Result<()> {
    let mut statement = connection.prepare(
        "SELECT candidate_kind,candidate_id,model,component,price_model,price_class,context_band,tokens,images
         FROM usage_image_price_rollups WHERE tokens>0 OR images>0"
    ).map_err(db_error)?;
    let mut rows = statement.query([]).map_err(db_error)?;
    while let Some(row) = rows.next().map_err(db_error)? {
        let kind: String = row.get(0).map_err(db_error)?;
        let member: String = row.get(1).map_err(db_error)?;
        let part = ImagePriceComponent {
            kind: serde_json::from_str(&row.get::<_, String>(3).map_err(db_error)?)
                .map_err(json_error)?,
            model: row.get(4).map_err(db_error)?,
            price_class: row.get(5).map_err(db_error)?,
            context_band: row.get(6).map_err(db_error)?,
            tokens: row.get::<_, i64>(7).map_err(db_error)?.max(0) as u64,
            images: row.get::<_, i64>(8).map_err(db_error)?.max(0) as u64,
        };
        let (value, source) = resolver.estimate_image_component(&kind, &member, &part);
        visit(ImageEstimate {
            kind,
            member,
            model: row.get(2).map_err(db_error)?,
            value,
            source,
        });
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct ImageUnits {
    tokens: u64,
    images: u64,
}

impl ImageUnits {
    fn take_from(part: &mut ImagePriceComponent) -> Self {
        Self {
            tokens: std::mem::take(&mut part.tokens),
            images: std::mem::take(&mut part.images),
        }
    }

    fn add(&mut self, other: Self) {
        self.tokens = self.tokens.saturating_add(other.tokens);
        self.images = self.images.saturating_add(other.images);
    }

    fn apply_to(self, part: &mut ImagePriceComponent) {
        part.tokens = self.tokens;
        part.images = self.images;
    }
}

#[derive(Default)]
struct ComponentUsage {
    period: ImageUnits,
    buckets: HashMap<u64, ImageUnits>,
}

pub(super) fn retained_estimates(
    connection: &Connection,
    filter: &usage::UsageFilter,
    resolver: &CatalogPriceResolver<'_>,
    window: Option<(u64, u64)>,
) -> Result<RetainedImageEstimates> {
    let mut statement = connection
        .prepare(&retained_image_rows_sql(filter))
        .map_err(db_error)?;
    let mut rows = statement
        .query(params_from_iter(filter.send_parameters()))
        .map_err(db_error)?;
    type ComponentKey = (String, String, String, ImagePriceComponent);
    let mut components = HashMap::<ComponentKey, ComponentUsage>::new();
    while let Some(row) = rows.next().map_err(db_error)? {
        let kind: String = row.get(0).map_err(db_error)?;
        let member: String = row.get(1).map_err(db_error)?;
        let model: String = row.get(2).map_err(db_error)?;
        let Some(image_json) = row.get::<_, Option<String>>(7).map_err(db_error)? else {
            continue;
        };
        let Ok(image) = serde_json::from_str(&image_json) else {
            continue;
        };
        let tokens = |index| {
            row.get::<_, Option<i64>>(index)
                .map(|value| value.map(|value| value.max(0) as u64))
                .map_err(db_error)
        };
        let input_tokens = tokens(3)?;
        let usage = ApiEquivalentUsage {
            input_tokens,
            output_tokens: tokens(4)?,
            total_tokens: tokens(5)?,
            ..Default::default()
        }
        .with_observed_rates(
            row.get::<_, Option<String>>(6)
                .map_err(db_error)?
                .as_deref(),
            input_tokens,
        );
        let at_ms = tokens(8)?.unwrap_or_default();
        let bucket =
            window.map(|(start, width)| start + at_ms.saturating_sub(start) / width * width);
        for mut part in image_price_components(&model, usage, &image) {
            let units = ImageUnits::take_from(&mut part);
            let group = components
                .entry((kind.clone(), member.clone(), model.clone(), part))
                .or_default();
            if let Some(bucket) = bucket {
                group.buckets.entry(bucket).or_default().add(units);
            } else {
                group.period.add(units);
            }
        }
    }

    let mut result = RetainedImageEstimates {
        period: Vec::with_capacity(components.len()),
        buckets: HashMap::new(),
    };
    for ((kind, member, model, mut part), group) in components {
        // Merge raw units for the period, not the already rounded bucket prices.
        let mut period = group.period;
        for (bucket, units) in group.buckets {
            period.add(units);
            units.apply_to(&mut part);
            let (value, _) = resolver.estimate_image_component(&kind, &member, &part);
            result.buckets.entry(bucket).or_default().merge(value);
        }
        period.apply_to(&mut part);
        let (value, source) = resolver.estimate_image_component(&kind, &member, &part);
        result.period.push(ImageEstimate {
            kind,
            member,
            model,
            value,
            source,
        });
    }
    Ok(result)
}
