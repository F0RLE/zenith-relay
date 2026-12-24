use super::super::usage::RollupTokenSample;
use super::*;
use zenith_relay_core::usage::UsageContextBand;
use zenith_relay_core::usage::split_reported_cache_write_tokens;

// Use one order for SQLite projections, conflict keys and bound delta values.
macro_rules! define_candidate_rollup {
    (
        keys: $first_key:ident $(, $key:ident)*;
        counters: $first_counter:ident $(, $counter:ident)* $(,)?;
        windows: $($window:ident),+;
    ) => {
        #[derive(Clone, Default, PartialEq, Eq)]
        pub(in crate::local_pool::store::telemetry_db) struct UsageAggregate {
            $first_key: String,
            $($key: String,)*
            $first_counter: i64,
            $($counter: i64,)*
            $($window: i64,)+
            legacy_schema: bool,
            image: Option<zenith_relay_core::usage::ImageUsage>,
        }

        const ROLLUP_KEYS_SQL: &str = concat!(stringify!($first_key), $(", ", stringify!($key),)*);
        pub(in crate::local_pool::store::telemetry_db) const CANDIDATE_ROLLUP_TOKEN_OFFSET: usize =
            [stringify!($first_key), $(stringify!($key)),*].len();
        const CANDIDATE_ROLLUP_COLUMNS_SQL: &str = concat!(
            stringify!($first_key), $(", ", stringify!($key),)*
            ", ", stringify!($first_counter), $(", ", stringify!($counter),)*
            $(", ", stringify!($window),)+
        );
        const ROLLUP_ADDITIONS_SQL: &str = concat!(
            define_candidate_rollup!(@add $first_counter),
            $(", ", define_candidate_rollup!(@add $counter),)*
            $(", ", define_candidate_rollup!(@add $window),)+
        );
        const MATCH_PENDING_SQL: &str = concat!(
            define_candidate_rollup!(@match_pending $first_key),
            $(" AND ", define_candidate_rollup!(@match_pending $key),)*
        );
        const MERGE_PENDING_SQL: &str = concat!(
            define_candidate_rollup!(@merge_pending $first_counter),
            $(", ", define_candidate_rollup!(@merge_pending $counter),)*
            $(", ", define_candidate_rollup!(@merge_pending $window),)+
        );
        const ROLLUP_VALUES_SQL: &str = concat!(
            "VALUES (?", $(define_candidate_rollup!(@slot $key),)*
            define_candidate_rollup!(@slot $first_counter),
            $(define_candidate_rollup!(@slot $counter),)* $(define_candidate_rollup!(@slot $window),)+ ")",
        );

        impl UsageAggregate {
            fn apply_scalar_delta(
                &self,
                transaction: &Transaction<'_>,
                multiplier: i64,
            ) -> rusqlite::Result<usize> {
                // Migrations 032–047 replay deltas before the new columns exist.
                if self.legacy_schema {
                    static LEGACY: LazyLock<String> = LazyLock::new(|| format!(
                        "INSERT INTO usage_candidate_rollups({ROLLUP_KEYS_SQL}, {columns}) VALUES (?, {slots})
                         ON CONFLICT({ROLLUP_KEYS_SQL}) DO UPDATE SET {updates}",
                        columns = concat!(stringify!($first_counter), $(", ", stringify!($counter),)*),
                        slots = concat!("?", $(define_candidate_rollup!(@slot $key),)* $(define_candidate_rollup!(@slot $counter),)*),
                        updates = concat!(define_candidate_rollup!(@add $first_counter), $(", ", define_candidate_rollup!(@add $counter),)*),
                    ));
                    return transaction.prepare_cached(&LEGACY)?.execute(params![
                        &self.$first_key, $(&self.$key,)*
                        self.$first_counter * multiplier, $(self.$counter * multiplier,)*
                    ]);
                }
                static UPSERT: LazyLock<String> =
                    LazyLock::new(|| candidate_rollup_upsert_sql(ROLLUP_VALUES_SQL));
                transaction.prepare_cached(&UPSERT)?.execute(params![
                    &self.$first_key,
                    $(&self.$key,)*
                    self.$first_counter * multiplier,
                    $(self.$counter * multiplier,)*
                    $(self.$window * multiplier,)+
                ])
            }
        }
    };
    (@add $column:ident) => {
        concat!(stringify!($column), " = ", stringify!($column), " + excluded.", stringify!($column))
    };
    (@match_pending $column:ident) => {
        concat!("pending.", stringify!($column), " = stored.", stringify!($column))
    };
    (@merge_pending $column:ident) => {
        concat!(
            "pending.", stringify!($column), " + COALESCE(stored.", stringify!($column), ", 0)"
        )
    };
    (@slot $column:ident) => {
        ", ?"
    };
}

define_candidate_rollup!(
    keys: candidate_kind, candidate_id, model, price_class, context_band;
    counters: input_tokens, cached_input_tokens, cache_write_input_tokens,
        cache_write_5m_tokens, cache_write_1h_tokens, unknown_cache_write_tokens,
        output_tokens, total_tokens, input_samples, cached_input_samples, cache_write_input_samples,
        output_samples, total_samples;
    windows: cache_write_30m_tokens, cache_write_12h_tokens;
);

impl UsageAggregate {
    pub(in crate::local_pool::store::telemetry_db) fn with_image(
        mut self,
        image: Option<zenith_relay_core::usage::ImageUsage>,
    ) -> Self {
        self.image = image;
        self
    }

    pub(in crate::local_pool::store::telemetry_db) fn apply_image_delta(
        &self,
        transaction: &Transaction<'_>,
        multiplier: i64,
    ) -> Result<()> {
        let Some(image) = &self.image else {
            return Ok(());
        };
        let usage = zenith_relay_core::ApiEquivalentUsage {
            input_tokens: (self.input_samples > 0).then_some(self.input_tokens.max(0) as u64),
            output_tokens: (self.output_samples > 0).then_some(self.output_tokens.max(0) as u64),
            total_tokens: (self.total_samples > 0).then_some(self.total_tokens.max(0) as u64),
            ..Default::default()
        }
        .with_aggregate_rates(&self.price_class, &self.context_band);
        let mut parts = zenith_relay_core::usage::image_price_components(&self.model, usage, image);
        if self.legacy_schema {
            for part in &mut parts {
                part.context_band = UsageContextBand::from_label(&part.context_band)
                    .legacy()
                    .as_label()
                    .to_owned();
            }
        }
        super::super::image_pricing::apply_delta(
            transaction,
            &self.candidate_kind,
            &self.candidate_id,
            &self.model,
            &parts,
            multiplier,
        )
    }

    pub(in crate::local_pool::store::telemetry_db) fn with_context_band(
        mut self,
        band: &str,
    ) -> Self {
        self.context_band = band.to_string();
        self
    }

    pub(in crate::local_pool::store::telemetry_db) fn with_price_class(
        mut self,
        class: &str,
    ) -> Self {
        self.price_class = class.to_string();
        self
    }

    pub(super) fn from_event(
        event: &UsageEvent,
        tokens: RollupTokenSample,
        cache_write_ttl: Option<&str>,
    ) -> Self {
        Self::from_values(
            if event.account_id.is_some() {
                "account"
            } else {
                "source"
            },
            event
                .account_id
                .as_deref()
                .unwrap_or(event.source_id.as_str()),
            event
                .resolved_model
                .as_deref()
                .or(event.requested_model.as_deref())
                .unwrap_or_default(),
            tokens,
            cache_write_ttl,
            event.applied_service_tier.as_deref(),
        )
        .with_image(event.image_usage.clone())
    }

    pub(in crate::local_pool::store::telemetry_db) fn from_row(
        row: &rusqlite::Row<'_>,
        offset: usize,
    ) -> rusqlite::Result<Self> {
        // Immutable migrations 032/034 use the pre-035 classification. Keep
        // their subtraction keys stable when new price classes are introduced.
        let mut aggregate = Self::from_row_current(row, offset)?;
        if !matches!(
            aggregate.price_class.as_str(),
            "standard" | "flex" | "priority" | "ultrafast"
        ) {
            aggregate.price_class = "standard".into();
        }
        Ok(aggregate)
    }

    pub(in crate::local_pool::store::telemetry_db) fn from_row_current(
        row: &rusqlite::Row<'_>,
        offset: usize,
    ) -> rusqlite::Result<Self> {
        let (mut aggregate, _) = Self::from_row_with_tokens(row, offset)?;
        aggregate.legacy_schema = true;
        aggregate.context_band = UsageContextBand::from_label(&aggregate.context_band)
            .legacy()
            .as_label()
            .to_owned();
        aggregate.unknown_cache_write_tokens +=
            aggregate.cache_write_30m_tokens + aggregate.cache_write_12h_tokens;
        Ok(aggregate)
    }

    /// Move only known, retained boundary rows. Image subrequests have their
    /// own input size; their old keys may differ from the enclosing request.
    pub(in crate::local_pool::store::telemetry_db) fn split_exact_context(
        transaction: &Transaction<'_>,
        row: &rusqlite::Row<'_>,
    ) -> Result<()> {
        let (mut current, _) = Self::from_row_with_tokens(row, 0).map_err(db_error)?;
        let band = UsageContextBand::from_label(&current.context_band);
        if band.legacy() != band {
            let previous = current.clone().with_context_band(band.legacy().as_label());
            previous
                .apply_scalar_delta(transaction, -1)
                .map_err(db_error)?;
            current
                .apply_scalar_delta(transaction, 1)
                .map_err(db_error)?;
        }
        current.image = row
            .get::<_, Option<String>>(10)
            .map_err(db_error)?
            .and_then(|raw| serde_json::from_str(&raw).ok());
        let svg = current.image.as_ref().and_then(|v| v.svg_usage.as_ref());
        let band = UsageContextBand::from_input_tokens(svg.and_then(|v| v.input_tokens));
        if band.legacy() != band {
            current.legacy_schema = true;
            current.apply_image_delta(transaction, -1)?;
            current.legacy_schema = false;
            current.apply_image_delta(transaction, 1)?;
        }
        Ok(())
    }

    pub(super) fn from_row_with_tokens(
        row: &rusqlite::Row<'_>,
        offset: usize,
    ) -> rusqlite::Result<(Self, RollupTokenSample)> {
        let candidate_kind: String = row.get(offset)?;
        let candidate_id: String = row.get(offset + 1)?;
        let model_id: String = row.get(offset + 2)?;
        let count = |index: usize| {
            row.get::<_, Option<i64>>(offset + index)
                .map(|value| value.map(rust_u64))
        };
        let tokens = RollupTokenSample {
            input: count(3)?,
            cached_input: count(4)?,
            cache_write_input: count(5)?,
            output: count(7)?,
            total: count(8)?,
        };
        let cache_write_ttl: Option<String> = row.get(offset + 6)?;
        let applied_service_tier: Option<String> = row.get(offset + 9)?;
        Ok((
            Self::from_values(
                &candidate_kind,
                &candidate_id,
                &model_id,
                tokens,
                cache_write_ttl.as_deref(),
                applied_service_tier.as_deref(),
            ),
            tokens,
        ))
    }

    fn from_values(
        candidate_kind: &str,
        candidate_id: &str,
        model: &str,
        tokens: RollupTokenSample,
        cache_write_ttl: Option<&str>,
        applied_service_tier: Option<&str>,
    ) -> Self {
        let stored_tokens = |count: Option<u64>| count.map(sql_u64).unwrap_or_default();
        let [
            cache_write_5m_tokens,
            cache_write_1h_tokens,
            cache_write_30m_tokens,
            cache_write_12h_tokens,
            unknown_cache_write_tokens,
        ] = split_reported_cache_write_tokens(cache_write_ttl, tokens.cache_write_input)
            .map(stored_tokens);
        Self {
            candidate_kind: candidate_kind.to_string(),
            candidate_id: candidate_id.to_string(),
            model: model.to_string(),
            price_class: zenith_relay_core::usage::UsagePriceClass::observed_label(
                applied_service_tier,
            ),
            context_band: zenith_relay_core::usage::UsageContextBand::from_input_tokens(
                tokens.input,
            )
            .as_label()
            .to_string(),
            input_tokens: stored_tokens(tokens.input),
            input_samples: i64::from(tokens.input.is_some()),
            cached_input_tokens: stored_tokens(tokens.cached_input),
            cached_input_samples: i64::from(tokens.cached_input.is_some()),
            cache_write_input_tokens: stored_tokens(tokens.cache_write_input),
            cache_write_input_samples: i64::from(tokens.cache_write_input.is_some()),
            cache_write_5m_tokens,
            cache_write_1h_tokens,
            cache_write_30m_tokens,
            cache_write_12h_tokens,
            unknown_cache_write_tokens,
            output_tokens: stored_tokens(tokens.output),
            output_samples: i64::from(tokens.output.is_some()),
            total_tokens: stored_tokens(tokens.total),
            total_samples: i64::from(tokens.total.is_some()),
            ..Self::default()
        }
    }
}

pub(in crate::local_pool::store::telemetry_db) fn candidate_rollup_upsert_sql(
    rows: &str,
) -> String {
    format!(
        "INSERT INTO usage_candidate_rollups({CANDIDATE_ROLLUP_COLUMNS_SQL}) {rows}
         ON CONFLICT({ROLLUP_KEYS_SQL}) DO UPDATE SET {ROLLUP_ADDITIONS_SQL}"
    )
}

pub(in crate::local_pool::store::telemetry_db) fn candidate_rollup_select_sql(
    pending: Option<&str>,
) -> String {
    let stored =
        format!("SELECT {CANDIDATE_ROLLUP_COLUMNS_SQL} FROM usage_candidate_rollups AS stored");
    let Some(pending) = pending else {
        return stored;
    };
    // Apply the same grouping as archival without regrouping unaffected rollups.
    format!(
        "WITH pending({CANDIDATE_ROLLUP_COLUMNS_SQL}) AS MATERIALIZED ({pending})
         {stored} WHERE NOT EXISTS (SELECT 1 FROM pending WHERE {MATCH_PENDING_SQL})
         UNION ALL
         SELECT {ROLLUP_KEYS_SQL}, {MERGE_PENDING_SQL}
         FROM pending LEFT JOIN usage_candidate_rollups AS stored USING ({ROLLUP_KEYS_SQL})"
    )
}

pub(in crate::local_pool::store::telemetry_db) fn apply_aggregate_delta(
    transaction: &Transaction<'_>,
    aggregate: &UsageAggregate,
    multiplier: i64,
) -> Result<()> {
    aggregate.apply_image_delta(transaction, multiplier)?;
    aggregate
        .apply_scalar_delta(transaction, multiplier)
        .map_err(db_error)?;
    Ok(())
}

#[cfg(test)]
mod legacy_decode_tests {
    use super::*;

    #[test]
    fn legacy_row_decode_keeps_immutable_migration_price_keys() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        let (legacy, current) = connection
            .query_row(
                "SELECT 'source', 'source', 'model', 150001, NULL, NULL, NULL,
                    10, 150011, 'premium_v2'",
                [],
                |row| {
                    Ok((
                        UsageAggregate::from_row(row, 0)?,
                        UsageAggregate::from_row_current(row, 0)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(legacy.price_class, "standard");
        assert_eq!(current.price_class, "premium_v2");
        assert_eq!(legacy.context_band, current.context_band);
        assert_eq!(legacy.input_tokens, current.input_tokens);
        assert_eq!(legacy.total_tokens, current.total_tokens);
    }
}
