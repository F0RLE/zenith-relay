use super::*;
use crate::local_pool::store::telemetry_db::{TelemetryDb, image_pricing, reader::ReportRead};
use buckets::{
    BUCKET_START_SQL, BucketParameters, GroupCounts, bucket_parameters, read_group_counts,
};
use equivalents::all_time_equivalents;
use std::collections::BTreeMap;
use zenith_relay_core::{
    pricing::PricingSourceSummary,
    protocol::{UsageBucket, UsageGroup},
};

const IMAGE_COUNT_OFFSET: usize = PRICED_AGGREGATE_WIDTH;
const MODEL_KEY_SQL: &str = "COALESCE(resolved_model, requested_model, '')";
const MEMBER_KEY_SQL: &str = "COALESCE(account_id, source_id, '')";

#[derive(Clone, Default)]
pub(in crate::local_pool::store::telemetry_db) struct ReportSummary {
    pub totals: UsageTotals,
    pub models: Vec<UsageGroup>,
    pub members: Vec<UsageGroup>,
    pub buckets: Vec<UsageBucket>,
    pub price_source: PricingSourceSummary,
    pub sends: u64,
}

#[derive(Default)]
struct Projection<T = UsageTotals> {
    totals: T,
    models: HashMap<String, T>,
    members: HashMap<String, T>,
}

impl ReportSummary {
    fn from_projections(
        requests: Projection,
        sends: Projection,
        cached_totals: Option<&UsageTotals>,
    ) -> Self {
        Self {
            sends: sends.totals.requests,
            totals: cached_totals
                .cloned()
                .unwrap_or_else(|| combine_totals(requests.totals, sends.totals)),
            models: groups(requests.models, sends.models),
            members: groups(requests.members, sends.members),
            ..Self::default()
        }
    }
}

fn add(target: &mut UsageTotals, totals: &UsageTotals) {
    apply_usage_totals_delta(target, totals, true);
    target.api_equivalent.merge(totals.api_equivalent);
}

impl<T: Default> Projection<T> {
    fn targets(&mut self, query: &UsageQuery, model: &str, member: &str) -> [Option<&mut T>; 3] {
        [
            Some(&mut self.totals),
            query
                .includes_models()
                .then(|| self.models.entry(model.to_string()).or_default()),
            query
                .includes_pool_members()
                .then(|| self.members.entry(member.to_string()).or_default()),
        ]
    }
}

impl Projection<UsageTotals> {
    fn add(&mut self, query: &UsageQuery, model: &str, member: &str, totals: UsageTotals) {
        for target in self.targets(query, model, member).into_iter().flatten() {
            add(target, &totals);
        }
    }
}

fn groups(
    mut requests: HashMap<String, UsageTotals>,
    sends: HashMap<String, UsageTotals>,
) -> Vec<UsageGroup> {
    let mut groups = sends
        .into_iter()
        .map(|(key, totals)| UsageGroup {
            totals: combine_totals(requests.remove(&key).unwrap_or_default(), totals),
            key,
            label: None,
        })
        .collect::<Vec<_>>();
    groups.sort_by(|a, b| {
        b.totals
            .requests
            .cmp(&a.totals.requests)
            .then(a.key.cmp(&b.key))
    });
    groups
}

fn logical_projection(
    connection: &Connection,
    query: &UsageQuery,
    filter: &UsageFilter,
    window: Option<&BucketParameters>,
) -> Result<(Projection, HashMap<u64, UsageTotals>)> {
    let mut requests = Projection::default();
    let where_sql = filter.where_sql();
    if let Some(window) = window
        && !query.includes_models()
        && !query.includes_pool_members()
    {
        // Overview needs only the time axis, not model/member keys in the sort.
        let mut statement = connection
            .prepare(&format!(
                "SELECT {BUCKET_START_SQL}, {USAGE_REQUEST_COLUMNS}
                 FROM request_logs{where_sql} GROUP BY 1 ORDER BY 1"
            ))
            .map_err(db_error)?;
        let mut rows = statement
            .query(params_from_iter(window.iter().chain(filter.parameters())))
            .map_err(db_error)?;
        let mut buckets = HashMap::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            let start_ms = rust_u64(row.get(0).map_err(db_error)?);
            let totals = usage_totals_from_row(row, 1).map_err(db_error)?;
            add(&mut requests.totals, &totals);
            buckets.insert(start_ms, totals);
        }
        return Ok((requests, buckets));
    }

    let bucketed = window.is_some();
    let bucket_sql = if bucketed { BUCKET_START_SQL } else { "NULL" };
    let mut request_buckets = BTreeMap::<i64, GroupCounts>::new();
    let request_grouping = if bucketed {
        "GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"
    } else {
        "GROUP BY 1, 2"
    };
    read_group_counts::<2>(
        connection,
        &format!(
            "SELECT {MODEL_KEY_SQL}, {MEMBER_KEY_SQL},
         {bucket_sql}, 0, {USAGE_REQUEST_COLUMNS} FROM request_logs{where_sql} {request_grouping}"
        ),
        window.into_iter().flatten().chain(filter.parameters()),
        bucketed,
        |[model, member], bucket, counts| {
            if let Some(bucket) = bucket {
                request_buckets
                    .entry(bucket.start_ms)
                    .or_insert_with(|| counts.empty_like())
                    .merge(counts)?;
            } else {
                requests.add(query, model, member, counts.totals(0));
            }
            Ok(())
        },
    )?;
    let buckets = request_buckets
        .into_iter()
        .map(|(start, counts)| (rust_u64(start), counts.totals(0)))
        .collect();
    Ok((requests, buckets))
}

/// Use the same logical and physical scans for period and timeline totals.
/// Merge raw sums before pricing each period group so rounding and coverage
/// remain independent of the chart interval.
pub(in crate::local_pool::store::telemetry_db) fn scoped_report_summary(
    connection: &Connection,
    query: &UsageQuery,
    filter: &UsageFilter,
    resolver: &CatalogPriceResolver<'_>,
) -> Result<ReportSummary> {
    let window = query
        .bucket_ms
        .map(|width| (query.from_ms.unwrap_or_default(), width));
    let bucketed = window.is_some();
    let bucket_sql = if bucketed { BUCKET_START_SQL } else { "NULL" };
    let window_parameters = window.map(|(start, width)| bucket_parameters(start, width));
    let (requests, mut request_buckets) =
        logical_projection(connection, query, filter, window_parameters.as_ref())?;
    let timestamp = if bucketed { "created_at, " } else { "" };
    let projection = send_projection(
        &format!("{timestamp}reasoning_tokens, is_image_usage, {USAGE_PRICING_INPUT_COLUMNS}"),
        filter.where_sql(),
    );
    // Period prices coalesce absent models to ""; the old bucket projection
    // prices absent and explicitly empty model IDs as separate groups.
    let (model_present, send_grouping) = if bucketed {
        (
            "(resolved_model IS NOT NULL OR requested_model IS NOT NULL)",
            "GROUP BY 1, 2, 3, 4, 5, 6, 7 ORDER BY 1, 2, 3, 4, 5, 6, 7",
        )
    } else {
        ("0", "GROUP BY 1, 2, 3, 4, 5")
    };
    let mut sends = Projection::default();
    let mut price_source = PricingSourceSummary::default();
    let mut send_buckets = BTreeMap::<u64, UsageTotals>::new();
    let mut has_images = false;
    read_group_counts::<5>(
        connection,
        &format!(
            "SELECT {CANDIDATE_USAGE_KEYS_SQL}, {USAGE_PRICE_CLASS_SQL}, {USAGE_CONTEXT_BAND_SQL},
         {bucket_sql}, {model_present},
         {API_EQUIVALENT_AGGREGATE_SQL}, SUM(is_image_usage), {USAGE_CONSUMPTION_COLUMNS}
         FROM ({projection}) {send_grouping}"
        ),
        window_parameters
            .iter()
            .flatten()
            .chain(filter.send_parameters()),
        bucketed,
        |[kind, member, model, class, band], bucket, counts| {
            let model_ref = bucket
                .as_ref()
                .map_or(!model.is_empty(), |bucket| bucket.model_present)
                .then_some(model.as_str());
            let mut totals = counts.totals(IMAGE_COUNT_OFFSET + 1);
            let (estimate, source) = resolver.estimate_with_source(
                kind,
                member,
                model_ref,
                counts.pricing_usage(class, band),
            );
            totals.api_equivalent = estimate;
            if let Some(bucket) = bucket {
                add(
                    send_buckets.entry(rust_u64(bucket.start_ms)).or_default(),
                    &totals,
                );
            } else {
                has_images |= counts.count(IMAGE_COUNT_OFFSET) > 0;
                price_source.observe(source);
                sends.add(query, model, member, totals);
            }
            Ok(())
        },
    )?;

    // Price image details only if the filtered physical sends contain images.
    if has_images {
        let images = image_pricing::retained_estimates(connection, filter, resolver, window)?;
        for image in images.period {
            for target in sends
                .targets(query, &image.model, &image.member)
                .into_iter()
                .flatten()
            {
                image_pricing::add_priced(&mut target.api_equivalent, image.value);
            }
            price_source.observe(image.source);
        }
        for (bucket, value) in images.buckets {
            image_pricing::add_priced(
                &mut send_buckets.entry(bucket).or_default().api_equivalent,
                value,
            );
        }
    }
    let buckets = send_buckets
        .into_iter()
        .map(|(start_ms, totals)| UsageBucket {
            start_ms,
            totals: combine_totals(
                request_buckets.remove(&start_ms).unwrap_or_default(),
                totals,
            ),
        })
        .collect();
    Ok(ReportSummary {
        buckets,
        price_source,
        ..ReportSummary::from_projections(requests, sends, None)
    })
}

fn retained_projections(
    connection: &Connection,
    query: &UsageQuery,
) -> Result<(Projection, Projection)> {
    let model = if query.includes_models() {
        MODEL_KEY_SQL
    } else {
        "''"
    };
    let member = if query.includes_pool_members() {
        MEMBER_KEY_SQL
    } else {
        "''"
    };
    let grouping = match (query.includes_models(), query.includes_pool_members()) {
        (true, true) => " GROUP BY 1, 2",
        (true, false) => " GROUP BY 1",
        (false, true) => " GROUP BY 2",
        (false, false) => "",
    };
    let read = |sql: String| -> Result<Projection> {
        let mut projection = Projection::<GroupCounts>::default();
        read_group_counts::<2>(
            connection,
            &format!("{sql}{grouping}"),
            [],
            false,
            |[model, member], _, counts| {
                for target in projection
                    .targets(query, model, member)
                    .into_iter()
                    .flatten()
                {
                    target.merge(counts)?;
                }
                Ok(())
            },
        )?;
        let totals = |groups: HashMap<_, GroupCounts>| {
            groups
                .into_iter()
                .map(|(key, counts)| (key, counts.totals(0)))
                .collect()
        };
        Ok(Projection {
            totals: projection.totals.totals(0),
            models: totals(projection.models),
            members: totals(projection.members),
        })
    };
    let requests = read(format!(
        "SELECT {model}, {member}, NULL, 0, {USAGE_REQUEST_COLUMNS} FROM request_logs"
    ))?;
    let sends = send_projection(
        &format!("{model} AS model_key, {member} AS member_key, {USAGE_CONSUMPTION_INPUT_COLUMNS}"),
        "",
    );
    let sends = read(format!(
        "SELECT COALESCE(model_key, ''), COALESCE(member_key, ''), NULL, 0,
         {USAGE_CONSUMPTION_COLUMNS} FROM ({sends})"
    ))?;
    Ok((requests, sends))
}

impl TelemetryDb {
    /// The all-time view includes archived pricing rollups and reuses
    /// incrementally maintained totals.
    pub(in crate::local_pool::store::telemetry_db) fn all_time_report_summary(
        &self,
        connection: &ReportRead<'_>,
        query: &UsageQuery,
        resolver: &CatalogPriceResolver<'_>,
    ) -> Result<ReportSummary> {
        let mut report = if let Some(totals) = &connection.totals
            && !query.includes_models()
            && !query.includes_pool_members()
        {
            let sends = send_projection("1", "");
            let sends = connection
                .query_row(&format!("SELECT COUNT(*) FROM ({sends})"), [], |row| {
                    row.get::<_, i64>(0).map(rust_u64)
                })
                .map_err(db_error)?;
            ReportSummary {
                totals: totals.clone(),
                sends,
                ..ReportSummary::default()
            }
        } else {
            let (requests, sends) = retained_projections(connection, query)?;
            let report =
                ReportSummary::from_projections(requests, sends, connection.totals.as_ref());
            if connection.totals.is_none() {
                self.remember_usage_totals(connection, &report.totals)?;
            }
            report
        };
        let equivalents =
            all_time_equivalents(connection, resolver, query.includes_pool_members())?;
        // Include rollups for archived rows even when they have no retained group.
        for estimate in equivalents.models.values() {
            report.totals.api_equivalent.merge(*estimate);
        }
        for (groups, prices) in [
            (&mut report.models, &equivalents.models),
            (&mut report.members, &equivalents.members),
        ] {
            for group in groups {
                group.totals.api_equivalent = prices.get(&group.key).copied().unwrap_or_default();
            }
        }
        report.price_source = equivalents.price_source;
        Ok(report)
    }
}
