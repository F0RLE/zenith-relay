use super::super::*;
#[cfg(test)]
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

// Keep the projection shared by both readers in the order consumed by usage_log_from_row.
const USAGE_LOG_COLUMNS: &str =
    "id, strftime('%Y-%m-%dT%H:%M:%SZ', created_at), request_id, attempt,
     local_key_id, source_id, candidate_id, account_id, requested_model,
     resolved_model, wire_api, transport, success, http_status, error_category, latency_ms,
     ttft_ms, generation_ms, input_tokens, cached_input_tokens,
     cache_write_input_tokens, reasoning_tokens, output_tokens, total_tokens,
     service_tier, applied_service_tier,
     COALESCE(routing_json, (SELECT data_json FROM usage_diagnostics WHERE id = routing_diagnostics_id)),
     COALESCE(tool_use_json, (SELECT data_json FROM usage_diagnostics WHERE id = tool_diagnostics_id)), error_origin,
     requested_reasoning_effort, effective_reasoning_effort, cache_write_ttl,
     client_context_id, upstream_error_json, image_usage_json";

impl TelemetryDb {
    pub(crate) fn request_diagnostics(&self, request_id: &str) -> Result<serde_json::Value> {
        use rusqlite::OptionalExtension;
        let connection = self.lock_connection()?;
        let final_request = connection
            .query_row(
                &format!("SELECT {USAGE_LOG_COLUMNS} FROM request_logs WHERE request_id = ?1"),
                [request_id],
                usage_log_from_row,
            )
            .optional()
            .map_err(db_error)?;
        let mut statement = connection.prepare(&format!(
            "SELECT {USAGE_LOG_COLUMNS} FROM request_attempts WHERE request_id = ?1 ORDER BY attempt DESC LIMIT 65"
        )).map_err(db_error)?;
        let mut attempts = statement
            .query_map([request_id], usage_log_from_row)
            .map_err(db_error)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_error)?;
        let reasoning_samples =
            super::super::support::reasoning::read_samples(&connection, final_request.as_ref())?;
        // Rendering, sorting and hashing the bounded report must not hold up the writer.
        drop(statement);
        drop(connection);
        if final_request.is_none() && attempts.is_empty() {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "No retained usage for this request",
            ));
        }
        let truncated = attempts.len() > 64;
        attempts.truncate(64);
        attempts.reverse();
        Ok(super::super::support::document_with_comparison(
            final_request.as_ref(),
            &attempts,
            truncated,
            Some(super::super::support::reasoning::document(
                reasoning_samples,
            )),
        ))
    }

    #[cfg(test)]
    pub fn list(&self, limit: u16) -> Result<Vec<UsageLog>> {
        let connection = self.lock_connection()?;
        let mut statement = connection
            .prepare(&format!(
                "SELECT {USAGE_LOG_COLUMNS} FROM request_logs ORDER BY id DESC LIMIT ?1"
            ))
            .map_err(db_error)?;
        let logs = statement
            .query_map([limit.clamp(1, 500)], usage_log_from_row)
            .map_err(db_error)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_error)?;
        Ok(logs)
    }

    #[cfg(test)]
    pub fn usage_page(&self, query: &UsageQuery) -> Result<LocalUsagePage> {
        self.usage_page_with_price_overrides(query, &BTreeMap::new(), &BTreeMap::new())
    }

    #[cfg(test)]
    pub fn usage_page_with_price_overrides(
        &self,
        query: &UsageQuery,
        price_overrides: &BTreeMap<String, ApiModelPriceOverride>,
        source_price_overrides: &SourcePriceOverrides,
    ) -> Result<LocalUsagePage> {
        let catalog = test_pricing_catalog();
        let context = test_pricing_context(price_overrides, source_price_overrides);
        self.usage_page_with_pricing(query, &catalog, &context)
    }

    pub fn usage_page_with_pricing(
        &self,
        query: &UsageQuery,
        catalog: &PricingCatalog,
        context: &PricingContext,
    ) -> Result<LocalUsagePage> {
        self.read_usage_page(query, catalog, context, true)
    }

    /// Read the selected sends and one lookahead key without building a report.
    pub fn usage_send_page_with_pricing(
        &self,
        query: &UsageQuery,
        catalog: &PricingCatalog,
        context: &PricingContext,
    ) -> Result<LocalUsagePage> {
        self.read_usage_page(query, catalog, context, false)
    }

    fn read_usage_page(
        &self,
        query: &UsageQuery,
        catalog: &PricingCatalog,
        context: &PricingContext,
        include_report: bool,
    ) -> Result<LocalUsagePage> {
        let (page, page_size) = query.normalized_page();
        let offset = u64::from(page.saturating_sub(1)) * u64::from(page_size);
        let resolver = CatalogPriceResolver::new(catalog, context);
        let report_key = if include_report {
            // Pagination and filter options don't change the scoped totals.
            let scope = UsageQuery {
                page: 1,
                page_size: 1,
                include_events: Some(false),
                include_filter_options: false,
                ..query.clone()
            };
            let key = serde_json::to_string(&scope).map_err(|_| {
                LocalPoolError::new(ErrorCode::Io, "Usage scope could not be serialized")
            })?;
            Some((key, resolver.revision_key()))
        } else {
            None
        };
        let filter = usage_filter(query);
        let connection = self.lock_report_connection()?;
        let usage_revision = connection.revision;
        let filter_options = query
            .include_filter_options
            .then(|| self.usage_filter_options_at_revision(&connection, query, usage_revision))
            .transpose()?;
        let (summary, remember) = if let Some((key, pricing_revision)) = report_key {
            let cached = self.usage_report_cache.lock().map_err(lock_error)?.get(
                &key,
                usage_revision,
                pricing_revision,
            );
            if let Some(summary) = cached {
                (summary, None)
            } else {
                #[cfg(test)]
                self.usage_report_builds.fetch_add(1, Ordering::Relaxed);
                let summary = if filter.includes_archived() {
                    self.all_time_report_summary(&connection, query, &resolver)?
                } else {
                    usage::scoped_report_summary(&connection, query, &filter, &resolver)?
                };
                (summary, Some((key, pricing_revision)))
            }
        } else {
            (ReportSummary::default(), None)
        };
        let mut has_more = false;
        let mut events = if query.includes_events() {
            usage_send_page(
                &connection,
                &filter,
                page_size,
                offset,
                (!include_report).then_some(&mut has_more),
            )?
        } else {
            Vec::new()
        };
        // All report rows belong to the same read snapshot. Pricing the owned
        // page below no longer needs to block request recording.
        drop(connection);
        price_events(&mut events, &resolver);
        if let Some((key, pricing_revision)) = remember {
            let mut cache = self.usage_report_cache.lock().map_err(lock_error)?;
            if self.usage_revision.load(Ordering::Acquire) == usage_revision {
                cache.remember(key, usage_revision, pricing_revision.to_owned(), &summary);
            }
        }
        let has_more = (!include_report).then_some(has_more);
        let total = match has_more {
            None => summary.sends,
            Some(_) if events.is_empty() => 0,
            Some(more) => offset + events.len() as u64 + u64::from(more),
        };
        Ok(LocalUsagePage {
            events,
            has_more,
            workload: query.workload,
            filter_options,
            total,
            page,
            page_size,
            total_pages: UsageQuery::page_count(total, page_size),
            pricing: PricingMetadata::for_catalog(
                catalog,
                summary.price_source,
                summary.totals.api_equivalent.unpriced_tokens,
            ),
            totals: summary.totals,
            models: summary.models,
            pool_members: summary.members,
            buckets: summary.buckets,
        })
    }
}

fn price_events(events: &mut [UsageLog], resolver: &CatalogPriceResolver<'_>) {
    for event in events {
        let kind = if event.account_id.is_some() {
            "account"
        } else {
            "source"
        };
        let member = event.account_id.as_deref().unwrap_or(&event.source_id);
        let model = event
            .resolved_model
            .as_deref()
            .or(event.requested_model.as_deref());
        let usage = zenith_relay_core::ApiEquivalentUsage::from_reported_tokens(
            event.input_tokens,
            event.cached_input_tokens,
            event.cache_write_input_tokens,
            event.cache_write_ttl.as_deref(),
            event.output_tokens,
            event.total_tokens,
        )
        .with_observed_rates(event.applied_service_tier.as_deref(), event.input_tokens);
        (event.api_equivalent, event.api_equivalent_breakdown) = match &event.image_usage {
            Some(image) => resolver.estimate_image_breakdown(kind, member, model, usage, image),
            None => resolver.estimate_breakdown(kind, member, model, usage),
        };
    }
}

/// Sort only storage keys, then decode the requested page under the same lock.
/// Loading full JSON rows before LIMIT makes first entry scale with all retained
/// diagnostic payloads, even though the screen renders only 50 sends.
fn usage_send_page(
    connection: &rusqlite::Connection,
    filter: &usage::UsageFilter,
    page_size: u32,
    offset: u64,
    has_more: Option<&mut bool>,
) -> Result<Vec<UsageLog>> {
    use rusqlite::OptionalExtension;

    let limit = page_size + u32::from(has_more.is_some());
    let cutoff_offset = SqlValue::Integer(sql_u64(
        offset.saturating_add(u64::from(limit.saturating_sub(1))),
    ));
    let where_sql = filter.where_sql();
    let cutoff = connection
        .prepare_cached(&format!(
            "SELECT created_at, ABS(id) FROM request_attempts{where_sql}
             ORDER BY created_at DESC, ABS(id) DESC LIMIT 1 OFFSET ?"
        ))
        .map_err(db_error)?
        .query_row(
            params_from_iter(filter.parameters().iter().chain([&cutoff_offset])),
            |row| Ok([SqlValue::Text(row.get(0)?), SqlValue::Integer(row.get(1)?)]),
        )
        .optional()
        .map_err(db_error)?;
    // A complete attempt prefix bounds every legacy send that can enter this
    // page. Keep ties; older keys already rank after the whole selected prefix.
    let sql = usage::send_page_keys_sql(where_sql, cutoff.is_some());
    let mut statement = connection.prepare(&sql).map_err(db_error)?;
    let pagination = [
        SqlValue::Integer(i64::from(limit)),
        SqlValue::Integer(sql_u64(offset)),
    ];
    let page_parameters = filter
        .send_parameters()
        .chain(cutoff.iter().flatten())
        .chain(&pagination);
    let mut keys = statement
        .query_map(params_from_iter(page_parameters), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
        })
        .map_err(db_error)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(db_error)?;
    if let Some(has_more) = has_more {
        *has_more = keys.len() > page_size as usize;
        // Do not decode even one diagnostic row from the next page.
        keys.truncate(page_size as usize);
    }
    let mut attempts = connection
        .prepare(&format!(
            "SELECT {USAGE_LOG_COLUMNS} FROM request_attempts WHERE rowid = ?1"
        ))
        .map_err(db_error)?;
    let mut requests = connection
        .prepare(&format!(
            "SELECT {USAGE_LOG_COLUMNS} FROM request_logs WHERE rowid = ?1"
        ))
        .map_err(db_error)?;
    keys.into_iter()
        .map(|(rowid, is_attempt)| {
            let statement = if is_attempt {
                &mut attempts
            } else {
                &mut requests
            };
            statement
                .query_row([rowid], usage_log_from_row)
                .map_err(db_error)
        })
        .collect()
}
