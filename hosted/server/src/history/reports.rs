mod csv;

use super::{App, Period};
use crate::{db, http, identity};
use axum::{
    Router,
    extract::{Path, RawQuery, Request, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use ring::hmac;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zenith_relay_core::is_hosted_model_id;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/usage/reports", post(start))
        .route("/api/hosted/v1/usage/reports/{id}", get(summary))
        .route("/api/hosted/v1/usage/reports/{id}/csv", get(export))
        .route("/api/hosted/v1/usage/requests", get(page))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartReport {
    hours: Period,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Page {
    report: Option<Uuid>,
    model: Option<String>,
    bucket: Option<i32>,
    key_id: Option<Uuid>,
    execution: Option<String>,
    before: Option<String>,
    id: Option<Uuid>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Overview,
    Page,
    Export,
}
impl View {
    fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Page => "page",
            Self::Export => "export",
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
            "Too many requests in this period.",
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
        auth.query_scalar("SELECT relay_hosted.start_usage_report($1,$2,$3,$4,$5)")
            .bind(p.hours.hours()),
    )
    .await?;
    Ok(http::success(checked_report(payload)?))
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
    if (q.report.is_none() && (q.id.is_none() || q.has_filter() || q.before.is_some()))
        || (q.id.is_some() && q.before.is_some())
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
    let (Ok(id), Some(mut q)) = (id.parse(), query::<Page>(raw.as_deref())) else {
        return Err(invalid());
    };
    if q.report.is_some() || q.before.is_some() || q.id.is_some() {
        return Err(invalid());
    }
    q.report = Some(id);
    read(s, h, q, View::Export).await
}

fn query<T: serde::de::DeserializeOwned>(raw: Option<&str>) -> Option<T> {
    http::parse_bounded_query(raw, 640).ok()
}

impl Page {
    fn has_filter(&self) -> bool {
        self.model.is_some()
            || self.bucket.is_some()
            || self.key_id.is_some()
            || self.execution.is_some()
    }

    // Model IDs cannot contain the separators. The session proof never leaves the server.
    fn cursor_input(&self, id: Uuid) -> String {
        format!(
            "usage-cursor-v2|{}|{}|{}|{}|{}|{id}",
            self.report.expect("report cursor"),
            self.model.as_deref().unwrap_or(""),
            self.bucket.unwrap_or(-1),
            self.key_id.map(|v| v.to_string()).unwrap_or_default(),
            self.execution.as_deref().unwrap_or("")
        )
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
    {
        return Err(invalid());
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, auth.session_tag().as_ref());
    let before = q
        .before
        .as_deref()
        .map(|raw| q.decode(&key, raw).ok_or_else(invalid))
        .transpose()?;
    static EXPORT_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _export_slot = if view == View::Export {
        match EXPORT_SLOTS.try_acquire() {
            Ok(permit) => Some(permit),
            Err(_) => {
                // An unavailable installation takes precedence over export contention.
                db::closed_setup(&s.pool, &s.origin)
                    .await
                    .map_err(|_| identity::unavailable())?;
                return Err(http::error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "export_busy",
                    "Too many downloads in progress.",
                )
                .into());
            }
        }
    } else {
        None
    };
    let report = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed
                "relay_hosted.read_usage_report($1,$4,$5,$6,$7,
            ROW($8::text,$9::integer,$10::uuid,$11::text)::relay_hosted.usage_filter,$12,$13,$14)"
            ),
            |query| {
                query
                    .bind(q.report)
                    .bind(&q.model)
                    .bind(q.bucket)
                    .bind(q.key_id)
                    .bind(&q.execution)
                    .bind(before)
                    .bind(q.id)
                    .bind(view.as_str())
            },
        )
        .await?;
    let mut payload = checked_report(report)?;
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
        let next = if let Some(last) = http::truncate_page(rows) {
            let id = rows[last]["request_id"]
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
        p.report = Some(Uuid::new_v4());
        assert_eq!(p.decode(&key, &cursor), None);
    }
}
