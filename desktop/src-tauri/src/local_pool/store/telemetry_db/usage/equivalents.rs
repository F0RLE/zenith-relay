use super::unrecorded_candidate_rollups_sql;
use crate::local_pool::{
    error::Result,
    store::telemetry_db::{
        UsageEquivalents, db_error, image_pricing,
        record::{CANDIDATE_ROLLUP_TOKEN_OFFSET, candidate_rollup_select_sql},
    },
};
use rusqlite::{Connection, Row};
use std::{collections::HashMap, sync::LazyLock};
use zenith_relay_core::{
    ApiEquivalentSummary, ApiEquivalentUsage, CatalogPriceResolver, ObservedUsageSums,
    pricing::{PriceSource, PricingSourceSummary},
};

static ROLLUP_ROWS_SQL: LazyLock<String> = LazyLock::new(|| candidate_rollup_select_sql(None));
static ALL_TIME_ROWS_SQL: LazyLock<String> =
    LazyLock::new(|| candidate_rollup_select_sql(Some(&unrecorded_candidate_rollups_sql(""))));

#[derive(Clone, Copy)]
enum RollupScope {
    Pool,
    AllTime,
}

#[derive(Clone, Copy)]
struct Contribution {
    value: ApiEquivalentSummary,
    source: PriceSource,
    image: bool,
}

impl Contribution {
    fn apply(self, total: &mut ApiEquivalentSummary) {
        if self.image {
            image_pricing::add_priced(total, self.value);
        } else {
            total.merge(self.value);
        }
    }
}

fn aggregate_usage_from_row(
    row: &Row<'_>,
    scope: RollupScope,
) -> rusqlite::Result<ApiEquivalentUsage> {
    let offset = CANDIDATE_ROLLUP_TOKEN_OFFSET;
    let price_class: String = row.get(offset - 2)?;
    let context_band: String = row.get(offset - 1)?;
    let token = |column| row.get(offset + column);
    let sample = |column| row.get(offset + column);
    // Pool payback keeps archived sums even when old rows lack sample counts.
    let sums = match scope {
        RollupScope::Pool => ObservedUsageSums::from_rollup_aggregate(token, sample)?,
        RollupScope::AllTime => ObservedUsageSums::from_priced_aggregate(token, sample)?,
    };
    Ok(ApiEquivalentUsage::from_observed_sums(sums)
        .with_aggregate_rates(&price_class, &context_band))
}

fn visit_rollup_prices(
    connection: &Connection,
    resolver: &CatalogPriceResolver<'_>,
    scope: RollupScope,
    mut visit: impl FnMut(&str, String, String, Contribution),
) -> Result<()> {
    let sql = match scope {
        RollupScope::Pool => ROLLUP_ROWS_SQL.as_str(),
        RollupScope::AllTime => ALL_TIME_ROWS_SQL.as_str(),
    };
    {
        let mut statement = connection.prepare(sql).map_err(db_error)?;
        let rows = statement
            .query_map([], |row| {
                let kind: String = row.get(0)?;
                let member: String = row.get(1)?;
                let model: String = row.get(2)?;
                let usage = aggregate_usage_from_row(row, scope)?;
                let (value, source) =
                    resolver.estimate_with_source(&kind, &member, Some(&model), usage);
                let price = Contribution {
                    value,
                    source,
                    image: false,
                };
                Ok((kind, member, model, price))
            })
            .map_err(db_error)?;
        for row in rows {
            let (kind, member, model, price) = row.map_err(db_error)?;
            visit(&kind, member, model, price);
        }
    }
    // Apply image coverage corrections after adding scalar token sums.
    image_pricing::visit_rollup_estimates(connection, resolver, |image| {
        visit(
            &image.kind,
            image.member,
            image.model,
            Contribution {
                value: image.value,
                source: image.source,
                image: true,
            },
        );
    })
}

#[derive(Default)]
pub(super) struct AllTimeEquivalents {
    pub models: HashMap<String, ApiEquivalentSummary>,
    pub members: HashMap<String, ApiEquivalentSummary>,
    pub price_source: PricingSourceSummary,
}

pub(super) fn all_time_equivalents(
    connection: &Connection,
    resolver: &CatalogPriceResolver<'_>,
    include_members: bool,
) -> Result<AllTimeEquivalents> {
    let mut equivalents = AllTimeEquivalents::default();
    visit_rollup_prices(
        connection,
        resolver,
        RollupScope::AllTime,
        |_, member, model, price| {
            if include_members {
                price.apply(equivalents.members.entry(member).or_default());
            }
            // The total still needs per-model image coverage without group rows.
            price.apply(equivalents.models.entry(model).or_default());
            equivalents.price_source.observe(price.source);
        },
    )?;
    Ok(equivalents)
}

pub(in crate::local_pool::store::telemetry_db) fn candidate_rollup_equivalents(
    connection: &Connection,
    resolver: &CatalogPriceResolver<'_>,
) -> Result<UsageEquivalents> {
    let mut equivalents = UsageEquivalents::default();
    visit_rollup_prices(
        connection,
        resolver,
        RollupScope::Pool,
        |kind, member, _, price| {
            let by_candidate = if kind == "account" {
                &mut equivalents.accounts
            } else {
                &mut equivalents.sources
            };
            price.apply(by_candidate.entry(member).or_default());
        },
    )?;
    Ok(equivalents)
}
