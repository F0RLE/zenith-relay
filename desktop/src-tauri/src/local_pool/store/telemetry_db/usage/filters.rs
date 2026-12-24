use super::{send_projection, sql_u64};
use crate::local_pool::{
    error::Result,
    store::telemetry_db::{
        CachedUsageFilterOptions, TelemetryDb, UsageFilterOptions, db_error, lock_error,
    },
};
use rusqlite::{Connection, params_from_iter, types::Value as SqlValue};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use zenith_relay_core::{
    WireApi,
    protocol::{UsageQuery, UsageWorkload},
    sql_like_contains_pattern,
    usage::codex_history_markers,
};

pub(in crate::local_pool::store::telemetry_db) struct UsageFilter {
    where_sql: String,
    parameters: Vec<SqlValue>,
    include_archived: bool,
}

impl UsageFilter {
    pub fn restrict_to_card(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let placeholders = vec!["?"; ids.len()].join(", ");
        self.where_sql = self.where_with(&format!("account_id IN ({placeholders})"));
        self.parameters
            .extend(ids.iter().cloned().map(SqlValue::Text));
        self.include_archived = false;
    }

    pub fn where_sql(&self) -> &str {
        &self.where_sql
    }

    pub fn parameters(&self) -> &[SqlValue] {
        &self.parameters
    }

    /// The optimized send projection applies the same filter in both branches.
    pub fn send_parameters(&self) -> impl Iterator<Item = &SqlValue> {
        self.parameters.iter().chain(&self.parameters)
    }

    pub fn where_with(&self, predicate: &str) -> String {
        let where_sql = self.where_sql();
        format!("{where_sql}{}{predicate}", predicate_conjunction(where_sql))
    }

    pub fn includes_archived(&self) -> bool {
        self.include_archived
    }
}

pub(super) fn predicate_conjunction(where_sql: &str) -> &'static str {
    if where_sql.is_empty() {
        " WHERE "
    } else {
        " AND "
    }
}

fn workload_predicate(workload: UsageWorkload, parameters: &mut Vec<SqlValue>) -> String {
    let conversation = workload == UsageWorkload::Conversation;
    let first = parameters.len();
    parameters.extend(
        codex_history_markers((!conversation).then_some(workload))
            .map(|marker| SqlValue::Text(marker.into())),
    );
    let placeholders = vec!["?"; parameters.len() - first].join(", ");
    if conversation {
        format!("(error_category IS NULL OR error_category NOT IN ({placeholders}))")
    } else {
        format!("error_category IN ({placeholders})")
    }
}

pub(in crate::local_pool::store::telemetry_db) fn usage_filter(query: &UsageQuery) -> UsageFilter {
    let mut clauses = Vec::new();
    let mut parameters = Vec::new();
    if let Some(from_ms) = query.from_ms {
        clauses.push("created_at >= datetime(? / 1000, 'unixepoch')");
        parameters.push(SqlValue::Integer(sql_u64(from_ms)));
    }
    if let Some(to_ms) = query.to_ms {
        clauses.push("created_at <= datetime(? / 1000, 'unixepoch')");
        parameters.push(SqlValue::Integer(sql_u64(to_ms)));
    }
    if let Some(model_query) = query.model_query.as_deref() {
        clauses.push("(requested_model LIKE ? ESCAPE '\\' OR resolved_model LIKE ? ESCAPE '\\')");
        let pattern = SqlValue::Text(sql_like_contains_pattern(model_query));
        parameters.extend([pattern.clone(), pattern]);
    }
    if let Some(source_or_account_query) = query.source_or_account_query.as_deref() {
        clauses.push("(source_id LIKE ? ESCAPE '\\' OR account_id LIKE ? ESCAPE '\\')");
        let pattern = SqlValue::Text(sql_like_contains_pattern(source_or_account_query));
        parameters.extend([pattern.clone(), pattern]);
    }
    let workload_sql;
    if let Some(workload) = query.workload {
        workload_sql = workload_predicate(workload, &mut parameters);
        clauses.push(&workload_sql);
    }
    if let Some(wire_api) = query.wire_api {
        if wire_api == WireApi::ChatCompletions {
            clauses.push("wire_api IN (?, ?)");
            parameters.extend([
                SqlValue::Text(wire_api.as_str().into()),
                SqlValue::Text("chatcompletions".into()),
            ]);
        } else {
            clauses.push("wire_api = ?");
            parameters.push(SqlValue::Text(wire_api.as_str().into()));
        }
    }
    if let Some(transport) = query.transport {
        clauses.push("transport = ?");
        parameters.push(SqlValue::Text(transport.as_str().into()));
    }
    if let Some(success) = query.success {
        clauses.push("success = ?");
        parameters.push(SqlValue::Integer(i64::from(success)));
        if !success {
            clauses.push(concat!(
                "NOT (COALESCE(json_extract(COALESCE(routing_json, ",
                "(SELECT data_json FROM usage_diagnostics WHERE id = routing_diagnostics_id)), ",
                "'$.attemptOutcome'), '') = 'tool_discovery' AND error_category IS NULL ",
                "AND http_status >= 200 AND http_status < 300)"
            ));
        }
    }
    if let Some(error_category) = query.error_category.as_deref() {
        clauses.push("error_category = ?");
        parameters.push(SqlValue::Text(error_category.into()));
    }
    if let Some(request_id_query) = query.request_id_query.as_deref() {
        clauses.push("request_id LIKE ? ESCAPE '\\'");
        parameters.push(SqlValue::Text(sql_like_contains_pattern(request_id_query)));
    }
    if let Some(request_id) = query.request_id.as_deref() {
        clauses.push("request_id = ?");
        parameters.push(SqlValue::Text(request_id.into()));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    // Range and timeline views have no archived rows even without SQL predicates.
    let include_archived =
        where_sql.is_empty() && query.range.is_none() && query.bucket_ms.is_none();
    UsageFilter {
        where_sql,
        parameters,
        include_archived,
    }
}

impl TelemetryDb {
    #[cfg(test)]
    pub(in crate::local_pool::store::telemetry_db) fn cached_usage_filter_options(
        &self,
        connection: &Connection,
        query: &UsageQuery,
    ) -> Result<UsageFilterOptions> {
        let revision = self.usage_revision.load(Ordering::Acquire);
        self.usage_filter_options_at_revision(connection, query, revision)
    }

    /// Read filter options at the pinned snapshot's revision.
    pub(in crate::local_pool::store::telemetry_db) fn usage_filter_options_at_revision(
        &self,
        connection: &Connection,
        query: &UsageQuery,
        revision: u64,
    ) -> Result<UsageFilterOptions> {
        {
            let cached = self.usage_filter_options_cache.lock().map_err(lock_error)?;
            if let Some(cached) = cached.as_ref().filter(|cached| {
                cached.usage_revision == revision
                    && cached.from_ms == query.from_ms
                    && cached.to_ms == query.to_ms
            }) {
                return Ok(cached.options.clone());
            }
        }
        #[cfg(test)]
        self.usage_filter_option_reads
            .fetch_add(1, Ordering::Relaxed);
        let options = usage_filter_options(connection, query)?;
        let mut cached = self.usage_filter_options_cache.lock().map_err(lock_error)?;
        if self.usage_revision.load(Ordering::Acquire) == revision {
            // Cache only the latest selected period.
            cached.replace(CachedUsageFilterOptions {
                usage_revision: revision,
                from_ms: query.from_ms,
                to_ms: query.to_ms,
                options: options.clone(),
            });
        }
        Ok(options)
    }
}

fn usage_filter_options(connection: &Connection, query: &UsageQuery) -> Result<UsageFilterOptions> {
    // Keep alternatives available after selecting a filter or changing pages.
    // Only the normalized period bounds constrain the available values.
    let filter = usage_filter(&UsageQuery {
        from_ms: query.from_ms,
        to_ms: query.to_ms,
        ..UsageQuery::default()
    });
    let history = send_projection(
        "wire_api, transport, error_category, requested_model, resolved_model, account_id, source_id",
        filter.where_sql(),
    );
    let mut statement = connection
        .prepare(&format!(
            "SELECT DISTINCT CASE WHEN wire_api = 'chatcompletions' \
             THEN 'chat_completions' ELSE wire_api END, transport, error_category, \
             requested_model, resolved_model, COALESCE(account_id, source_id, '') \
             FROM ({history})"
        ))
        .map_err(db_error)?;
    let mut rows = statement
        .query(params_from_iter(filter.send_parameters()))
        .map_err(db_error)?;
    let mut values: [BTreeSet<String>; 6] = std::array::from_fn(|_| BTreeSet::new());
    while let Some(row) = rows.next().map_err(db_error)? {
        for (column, options) in values.iter_mut().enumerate() {
            if let Some(value) = row
                .get::<_, Option<String>>(column)
                .map_err(db_error)?
                .filter(|value| !value.is_empty())
            {
                options.insert(value);
            }
        }
    }
    let [
        wire_apis,
        transports,
        error_categories,
        requested_models,
        resolved_models,
        pool_members,
    ] = values;
    Ok(UsageFilterOptions {
        models: requested_models.union(&resolved_models).cloned().collect(),
        pool_members: pool_members.into_iter().collect(),
        wire_apis: wire_apis.into_iter().collect(),
        transports: transports.into_iter().collect(),
        error_categories: error_categories.into_iter().collect(),
    })
}
