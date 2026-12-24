use super::{
    super::{
        LocalPoolError, Result, TelemetryDb, UsageLog, UsageQuery, db_error,
        lifecycle::DATABASE_BUSY_TIMEOUT, support, usage, usage_filter, usage_log_from_row,
    },
    USAGE_LOG_COLUMNS,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Statement, params_from_iter};
use serde::Serialize;
use serde_json::Value;
use std::io::Write;

mod cache;

const MAX_ATTEMPTS: usize = 64;

struct DiagnosticRows {
    final_request: Option<UsageLog>,
    attempts: Vec<UsageLog>,
    reasoning_samples: support::reasoning::Samples,
}

impl DiagnosticRows {
    fn document(mut self, export: &support::ExportContext) -> Value {
        let truncated = self.attempts.len() > MAX_ATTEMPTS;
        self.attempts.truncate(MAX_ATTEMPTS);
        self.attempts.reverse();
        support::document_with_comparison(
            export,
            self.final_request.as_ref(),
            &self.attempts,
            truncated,
            Some(support::reasoning::document(self.reasoning_samples)),
        )
    }
}

struct DiagnosticReader<'a> {
    connection: &'a Connection,
    final_request: Statement<'a>,
    attempts: Statement<'a>,
}

impl<'a> DiagnosticReader<'a> {
    fn new(connection: &'a Connection) -> Result<Self> {
        let final_request = connection
            .prepare(&format!(
                "SELECT {USAGE_LOG_COLUMNS} FROM request_logs WHERE request_id = ?1"
            ))
            .map_err(db_error)?;
        let attempts = connection
            .prepare(&format!(
                "SELECT {USAGE_LOG_COLUMNS} FROM request_attempts WHERE request_id = ?1
                 ORDER BY attempt DESC LIMIT {}",
                MAX_ATTEMPTS + 1
            ))
            .map_err(db_error)?;
        Ok(Self {
            connection,
            final_request,
            attempts,
        })
    }

    fn read(&mut self, request_id: &str) -> Result<DiagnosticRows> {
        let final_request = self
            .final_request
            .query_row([request_id], usage_log_from_row)
            .optional()
            .map_err(db_error)?;
        let attempts = self
            .attempts
            .query_map([request_id], usage_log_from_row)
            .map_err(db_error)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_error)?;
        if final_request.is_none() && attempts.is_empty() {
            return Err(LocalPoolError::invalid_state(
                "No retained usage for this request",
            ));
        }
        let reasoning_samples =
            support::reasoning::read_samples(self.connection, final_request.as_ref())?;
        Ok(DiagnosticRows {
            final_request,
            attempts,
            reasoning_samples,
        })
    }
}

impl TelemetryDb {
    pub(crate) fn request_diagnostics(&self, request_id: &str) -> Result<Value> {
        let evidence = {
            let connection = self.lock_snapshot_connection()?;
            DiagnosticReader::new(&connection)?.read(request_id)?
        };
        let export = support::ExportContext::new();
        let body = evidence.document(&export);
        Ok(export.standalone(body))
    }

    pub(crate) fn write_usage_export(
        &self,
        query: &UsageQuery,
        output: &mut impl Write,
    ) -> Result<()> {
        let path = self
            .lock_connection()?
            .path()
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        let Some(path) = path else {
            let connection = self.lock_connection()?;
            return write_usage_export(&connection, query, output);
        };
        // Keep the export snapshot separate from the writer and UI report reader.
        let mut reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(db_error)?;
        reader
            .busy_timeout(DATABASE_BUSY_TIMEOUT)
            .map_err(db_error)?;
        reader
            .execute_batch("PRAGMA temp_store = FILE;")
            .map_err(db_error)?;
        let snapshot = reader.transaction().map_err(db_error)?;
        write_usage_export(&snapshot, query, output)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportedRequest {
    matched_attempts: Vec<u16>,
    diagnostics: Value,
}

fn write_usage_export(
    connection: &Connection,
    query: &UsageQuery,
    output: &mut impl Write,
) -> Result<()> {
    let filter = usage_filter(query);
    let sends = usage::send_projection("request_id, attempt, created_at", filter.where_sql());
    let mut statement = connection
        .prepare(&format!(
            "SELECT request_id, json_group_array(attempt ORDER BY attempt) FROM ({sends})
             GROUP BY request_id ORDER BY MAX(created_at) DESC, request_id"
        ))
        .map_err(db_error)?;
    let mut matches = statement
        .query(params_from_iter(filter.send_parameters()))
        .map_err(db_error)?;
    let mut diagnostics = DiagnosticReader::new(connection)?;

    let export = support::ExportContext::new();
    let header = serde_json::to_vec(&export.usage_header()).map_err(LocalPoolError::io)?;
    let header_fields = header
        .strip_suffix(b"}")
        .expect("export header is an object");
    output
        .write_all(header_fields)
        .map_err(LocalPoolError::io)?;
    output
        .write_all(b",\"requests\":[")
        .map_err(LocalPoolError::io)?;
    let mut cache = cache::Breakdown::default();
    let mut first = true;
    while let Some(row) = matches.next().map_err(db_error)? {
        let request_id: String = row.get(0).map_err(db_error)?;
        let attempts: String = row.get(1).map_err(db_error)?;
        let matched_attempts: Vec<u16> = serde_json::from_str(&attempts)
            .map_err(|_| LocalPoolError::io("Invalid usage attempt numbers"))?;
        let rows = diagnostics.read(&request_id)?;
        cache.observe(&rows, &matched_attempts);
        let entry = ExportedRequest {
            matched_attempts,
            diagnostics: rows.document(&export),
        };
        let separator = if first { b"\n".as_slice() } else { b",\n" };
        output.write_all(separator).map_err(LocalPoolError::io)?;
        serde_json::to_writer(&mut *output, &entry).map_err(LocalPoolError::io)?;
        first = false;
    }
    output
        .write_all(b"\n],\"cacheBreakdown\":")
        .map_err(LocalPoolError::io)?;
    serde_json::to_writer(&mut *output, &cache).map_err(LocalPoolError::io)?;
    output.write_all(b"}\n").map_err(LocalPoolError::io)
}
