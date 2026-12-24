use super::filters::predicate_conjunction;

/// Match the physical-send view without carrying diagnostic JSON through an
/// aggregate, DISTINCT or page sort. Filters are pushed into both branches;
/// their positional parameters must therefore be bound twice, in branch order.
pub(in crate::local_pool::store::telemetry_db) fn send_projection(
    columns: &str,
    where_sql: &str,
) -> String {
    send_projection_with_columns(columns, columns, where_sql, None)
}

pub(in crate::local_pool::store::telemetry_db) fn send_projection_with_columns(
    attempt_columns: &str,
    legacy_columns: &str,
    where_sql: &str,
    legacy_predicate: Option<&str>,
) -> String {
    let conjunction = predicate_conjunction(where_sql);
    let mut projection = format!(
        "SELECT {attempt_columns} FROM request_attempts{where_sql}
         UNION ALL SELECT {legacy_columns} FROM request_logs{where_sql}{conjunction}{LEGACY_SEND_PREDICATE}"
    );
    if let Some(predicate) = legacy_predicate {
        projection.push_str(" AND ");
        projection.push_str(predicate);
    }
    projection
}

pub(in crate::local_pool::store::telemetry_db) fn send_page_keys_sql(
    where_sql: &str,
    bound_legacy: bool,
) -> String {
    let projection = send_projection_with_columns(
        "rowid AS storage_id, 1 AS is_attempt, created_at, ABS(id) AS sort_id",
        "rowid AS storage_id, 0 AS is_attempt, created_at, ABS(id) AS sort_id",
        where_sql,
        bound_legacy.then_some("(created_at, ABS(id)) >= (?, ?)"),
    );
    format!("{projection} ORDER BY created_at DESC, sort_id DESC LIMIT ? OFFSET ?")
}

const LEGACY_SEND_PREDICATE: &str = "NOT EXISTS (SELECT 1 FROM request_attempts
     WHERE request_attempts.request_id = request_logs.request_id
         AND request_attempts.attempt = request_logs.attempt)";
