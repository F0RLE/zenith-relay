mod csv;

use super::{App, Period};
use crate::{db, http, identity};
use axum::{
    Extension, Router,
    extract::{Path, RawQuery, Request, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use ring::hmac;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;
use zenith_relay_core::{WireApi, is_hosted_model_id};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/usage/reports", post(start))
        .route("/api/hosted/v1/usage/reports/{id}", get(summary))
        .route("/api/hosted/v1/usage/reports/{id}/csv", get(export))
        .route("/api/hosted/v1/usage/reports/{id}/json", get(export_json))
        .route("/api/hosted/v1/usage/reports/{id}/pin", post(pin))
        .route("/api/hosted/v1/usage/updates", get(updates))
        .route("/api/hosted/v1/usage/requests", get(page))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartReport {
    hours: Period,
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    live: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Page {
    report: Option<Uuid>,
    model: Option<String>,
    bucket: Option<i32>,
    key_id: Option<Uuid>,
    execution: Option<String>,
    accounting: Option<String>,
    protocol: Option<String>,
    transport: Option<String>,
    search: Option<String>,
    today: Option<bool>,
    limit: Option<usize>,
    before: Option<String>,
    id: Option<Uuid>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Overview,
    Page,
    Export,
    DiagnosticExport,
}
impl View {
    fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Page => "page",
            Self::Export => "export",
            Self::DiagnosticExport => "diagnostic_export",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Series {
    model: Option<String>,
}

fn invalid() -> http::Rejection {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_filter",
        "Invalid usage filter.",
    )
    .into()
}

fn checked_report(payload: Value) -> http::ResponseResult<Value> {
    if !payload.is_object() {
        return Err(identity::unavailable().into());
    }
    let Some(code) = payload["error"].as_str() else {
        return Ok(payload);
    };
    let response = match code {
        "invalid_filter" => return Err(invalid()),
        "report_not_found" => http::error(
            StatusCode::NOT_FOUND,
            "report_not_found",
            "Usage report not available.",
        ),
        "report_busy" => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "report_busy",
            "Too many active usage reports.",
        ),
        "report_too_large" => http::error(
            StatusCode::TOO_MANY_REQUESTS,
            "report_too_large",
            "Too many matching requests. Narrow the filters.",
        ),
        _ => identity::unavailable(),
    };
    Err(response.into())
}

async fn start(State(s): State<App>, req: Request) -> http::ResponseResult {
    let auth = identity::credential(&s, req.headers(), true)?;
    let Some(p) = crate::setup::credential::<StartReport>(req).await else {
        return Err(invalid());
    };
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| identity::unavailable())?;
    let payload = identity::fetch_payload(
        &s.pool,
        auth.query_scalar("SELECT relay_hosted.start_usage_snapshot($1,$2,$3,$4,$5,$6,$7)")
            .bind(p.hours.hours())
            .bind(p.refresh)
            .bind(p.live),
    )
    .await?;
    Ok(http::success(checked_report(payload)?))
}

async fn pin(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> http::ResponseResult {
    let id = id.parse::<Uuid>().map_err(|_| invalid())?;
    let auth = identity::credential(&s, &h, true)?;
    let payload = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed "relay_hosted.pin_usage_report($1,$4,$5,$6,$7)"),
            |q| q.bind(id),
        )
        .await?;
    Ok(http::success(checked_report(payload)?))
}

async fn updates_scope(s: &App, h: &HeaderMap) -> http::ResponseResult<http::UsageScope> {
    let auth = identity::credential(s, h, false)?;
    let key: String = auth.closed_read(
        &s.pool,
        db::current_installation_query!(closed "relay_hosted.customer_usage_signal($1,$4,$5,$6)"),
        std::convert::identity,
    ).await?;
    let mut scope = [0; 32];
    hex::decode_to_slice(&key, &mut scope).map_err(|_| identity::unavailable())?;
    Ok(scope)
}

async fn updates(
    State(s): State<App>,
    Extension(updates): Extension<Arc<http::UsageUpdates>>,
    h: HeaderMap,
) -> http::ResponseResult {
    let scope = updates_scope(&s, &h).await?;
    updates.response(Some(scope), move || {
        let (s, h) = (s.clone(), h.clone());
        async move {
            if updates_scope(&s, &h).await? != scope {
                return Err(identity::denied().into());
            }
            Ok(())
        }
    })
}

async fn summary(
    State(s): State<App>,
    h: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let (Ok(id), Some(q)) = (id.parse(), query::<Series>(raw.as_deref())) else {
        return Err(invalid());
    };
    read(
        s,
        h,
        Page {
            report: Some(id),
            model: q.model,
            ..Page::default()
        },
        View::Overview,
    )
    .await
}

async fn page(State(s): State<App>, h: HeaderMap, RawQuery(raw): RawQuery) -> http::ResponseResult {
    let Some(q) = query::<Page>(raw.as_deref()) else {
        return Err(invalid());
    };
    if (q.report.is_none() && (q.id.is_none() || q.has_filter()))
        || (q.id.is_some() && (q.before.is_some() || q.limit.is_some()))
    {
        return Err(invalid());
    }
    read(s, h, q, View::Page).await
}

async fn export(
    State(s): State<App>,
    h: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    download(s, h, id, raw, View::Export).await
}

async fn export_json(
    State(s): State<App>,
    h: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    download(s, h, id, raw, View::DiagnosticExport).await
}

async fn download(
    s: App,
    h: HeaderMap,
    id: String,
    raw: Option<String>,
    view: View,
) -> http::ResponseResult {
    let (Ok(id), Some(mut q)) = (id.parse(), query::<Page>(raw.as_deref())) else {
        return Err(invalid());
    };
    if q.report.is_some() || q.before.is_some() || q.id.is_some() || q.limit.is_some() {
        return Err(invalid());
    }
    q.report = Some(id);
    read(s, h, q, view).await
}

fn query<T: serde::de::DeserializeOwned>(raw: Option<&str>) -> Option<T> {
    http::parse_bounded_query(raw, 1536).ok()
}

impl Page {
    fn has_filter(&self) -> bool {
        self.model.is_some()
            || self.bucket.is_some()
            || self.key_id.is_some()
            || self.execution.is_some()
            || self.accounting.is_some()
            || self.protocol.is_some()
            || self.transport.is_some()
            || self.search.is_some()
            || self.today.is_some()
    }

    fn cursor_input(&self, id: Uuid) -> String {
        json!([
            "usage-cursor-v3",
            self.report,
            self.model,
            self.bucket,
            self.key_id,
            self.execution,
            self.accounting,
            self.protocol,
            self.transport,
            self.search,
            self.today,
            self.limit(),
            id
        ])
        .to_string()
    }

    fn limit(&self) -> usize {
        self.limit.unwrap_or(32)
    }
    fn decode(&self, key: &hmac::Key, cursor: &str) -> Option<Uuid> {
        let (id, tag) = cursor.split_once('.')?;
        if id.len() != 36 || tag.len() != 64 {
            return None;
        }
        let id = id.parse().ok()?;
        let mut bytes = [0; 32];
        hex::decode_to_slice(tag, &mut bytes).ok()?;
        hmac::verify(key, self.cursor_input(id).as_bytes(), &bytes).ok()?;
        Some(id)
    }
    fn encode(&self, key: &hmac::Key, id: Uuid) -> String {
        format!(
            "{id}.{}",
            hex::encode(hmac::sign(key, self.cursor_input(id).as_bytes()).as_ref())
        )
    }
}

async fn read(s: App, h: HeaderMap, q: Page, view: View) -> http::ResponseResult {
    let auth = identity::credential(&s, &h, false)?;
    if q.model.as_deref().is_some_and(|m| !is_hosted_model_id(m))
        || q.bucket.is_some_and(|i| !(0..30).contains(&i))
        || q.execution.as_deref().is_some_and(|state| {
            !matches!(
                state,
                "reserved" | "dispatched" | "completed" | "incomplete" | "failed" | "uncertain"
            )
        })
        || q.accounting
            .as_deref()
            .is_some_and(|state| !matches!(state, "held" | "pending" | "settled" | "released"))
        || q.protocol.as_deref().is_some_and(|value| {
            value != "images"
                && !WireApi::ALL_NATIVE
                    .iter()
                    .any(|wire| wire.as_str() == value)
        })
        || q.transport
            .as_deref()
            .is_some_and(|value| !matches!(value, "http" | "websocket"))
        || q.search.as_deref().is_some_and(|value| {
            !(1..=64).contains(&value.chars().count())
                || value.chars().any(|c| c.is_ascii_control())
        })
        || q.today == Some(false)
        || !matches!(q.limit(), 8 | 16 | 32)
    {
        return Err(invalid());
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, auth.session_tag().as_ref());
    let before = q
        .before
        .as_deref()
        .map(|raw| q.decode(&key, raw).ok_or_else(invalid))
        .transpose()?;
    let _export_slot = if matches!(view, View::Export | View::DiagnosticExport) {
        // Do not hold a connection while waiting. The report query checks
        // this session and its access to the snapshot again after admission.
        let scope = updates_scope(&s, &h).await?;
        let format = if view == View::Export {
            http::usage_export::Format::Csv
        } else {
            http::usage_export::Format::Json
        };
        Some(http::usage_export::permit(Some(scope), format).await?)
    } else {
        None
    };
    let statement = if view == View::DiagnosticExport {
        db::current_installation_query!(closed
            "relay_hosted.customer_usage_export($1,$4,$5,$6,$7,
            ROW($8::text,$9::integer,$10::uuid,$11::text,$12::text,$13::text,$14::text,$15::text,$16::boolean
                )::relay_hosted.usage_filter)")
    } else {
        db::current_installation_query!(closed
            "relay_hosted.read_usage_report($1,$4,$5,$6,$7,
            ROW($8::text,$9::integer,$10::uuid,$11::text,$12::text,$13::text,$14::text,$15::text,$16::boolean
                )::relay_hosted.usage_filter,$17,$18,$19)")
    };
    let report = auth
        .closed_read(&s.pool, statement, |query| {
            let query = query
                .bind(q.report)
                .bind(&q.model)
                .bind(q.bucket)
                .bind(q.key_id)
                .bind(&q.execution)
                .bind(&q.accounting)
                .bind(&q.protocol)
                .bind(&q.transport)
                .bind(&q.search)
                .bind(q.today);
            if view == View::DiagnosticExport {
                query
            } else {
                query.bind(before).bind(q.id).bind(view.as_str())
            }
        })
        .await?;
    let mut payload = checked_report(report)?;
    if view == View::DiagnosticExport {
        return http::usage_export::response(payload, false);
    }
    if view == View::Export {
        let bytes = csv::render(payload).ok_or_else(identity::unavailable)?;
        use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
        return Ok((
            [
                (CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    CONTENT_DISPOSITION,
                    "attachment; filename=\"relay-usage.csv\"",
                ),
            ],
            bytes,
        )
            .into_response());
    }
    if view == View::Page {
        let rows = payload["items"]
            .as_array_mut()
            .ok_or_else(identity::unavailable)?;
        let next = if rows.len() > q.limit() {
            rows.truncate(q.limit());
            let id = rows[q.limit() - 1]["request_id"]
                .as_str()
                .and_then(|i| i.parse().ok())
                .ok_or_else(identity::unavailable)?;
            Some(q.encode(&key, id))
        } else {
            None
        };
        payload["next_before"] = json!(next);
    }
    Ok(http::success(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_only_works_in_its_session_report_and_filter() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[1; 32]);
        let other = hmac::Key::new(hmac::HMAC_SHA256, &[2; 32]);
        let mut p = Page {
            report: Some(Uuid::new_v4()),
            model: Some("m".into()),
            bucket: Some(0),
            key_id: Some(Uuid::new_v4()),
            execution: Some("completed".into()),
            ..Page::default()
        };
        let id = Uuid::new_v4();
        let cursor = p.encode(&key, id);
        assert_eq!(p.decode(&key, &cursor), Some(id));
        assert_eq!(p.decode(&other, &cursor), None);
        p.bucket = None;
        assert_eq!(p.decode(&key, &cursor), None);
        p.bucket = Some(0);
        p.model = None;
        assert_eq!(p.decode(&key, &cursor), None);
        p.model = Some("m".into());
        let key_id = p.key_id;
        p.key_id = Some(Uuid::new_v4());
        assert_eq!(p.decode(&key, &cursor), None);
        p.key_id = key_id;
        p.execution = Some("failed".into());
        assert_eq!(p.decode(&key, &cursor), None);
        p.execution = Some("completed".into());
        p.search = Some("id".into());
        assert_eq!(p.decode(&key, &cursor), None);
        p.search = None;
        p.accounting = Some("settled".into());
        assert_eq!(p.decode(&key, &cursor), None);
        p.accounting = None;
        p.protocol = Some("messages".into());
        assert_eq!(p.decode(&key, &cursor), None);
        p.protocol = None;
        p.transport = Some("http".into());
        assert_eq!(p.decode(&key, &cursor), None);
        p.transport = None;
        p.today = Some(true);
        assert_eq!(p.decode(&key, &cursor), None);
        p.today = None;
        p.limit = Some(8);
        assert_eq!(p.decode(&key, &cursor), None);
        p.limit = Some(32);
        assert_eq!(p.decode(&key, &cursor), Some(id));
        p.report = Some(Uuid::new_v4());
        assert_eq!(p.decode(&key, &cursor), None);
    }
}
