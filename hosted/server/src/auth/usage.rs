use super::*;
use axum::{
    Extension,
    extract::{Path, RawQuery},
};
use serde::Deserialize;
use serde_json::Value;
use url::form_urlencoded;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    hours: Option<i32>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    model: Option<String>,
    workspace_id: Option<Uuid>,
    key_id: Option<Uuid>,
    source_id: Option<Uuid>,
    execution: Option<String>,
    accounting: Option<String>,
    stage: Option<String>,
    origin: Option<String>,
    category: Option<String>,
    severity: Option<String>,
    code: Option<String>,
    before: Option<Uuid>,
    issues: Option<bool>,
}

pub(super) fn page_target(target: &str) -> bool {
    if matches!(
        target,
        super::service::SETUP_PAGE
            | super::service::SERVICE_PAGE
            | super::PROFILE_PAGE
            | "/admin/referrals"
            | "/admin/economics"
            | "/admin/models"
            | "/admin/pools?tab=models"
            | "/admin/overview?tab=workers"
            | "/admin/pools?tab=workers"
            | "/admin/connections"
            | "/admin/connections?tab=accounts"
            | "/admin/connections?tab=api"
            | "/admin/connections?tab=proxies"
            | "/admin/connections?tab=automations"
            | "/admin/connections?tab=trash"
    ) {
        return true;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/admin/usage"
        && !path
            .strip_prefix("/admin/usage/requests/")
            .is_some_and(is_route_uuid)
    {
        return false;
    }
    if query.len() > 1024
        || query
            .bytes()
            .any(|b| !b.is_ascii_graphic() || matches!(b, b'#' | b'\\'))
    {
        return false;
    }
    let mut filters = form_urlencoded::Serializer::new(String::new());
    let mut tab = false;
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if name == "tab" {
            if tab || !matches!(value.as_ref(), "requests" | "errors") {
                return false;
            }
            tab = true;
        } else if name == "before"
            || name == "issues"
            || value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b))
        {
            return false;
        } else {
            filters.append_pair(&name, &value);
        }
    }
    serde_urlencoded::from_str::<Filter>(&filters.finish()).is_ok()
}

fn is_route_uuid(raw: &str) -> bool {
    Uuid::parse_str(raw).is_ok_and(|id| id.to_string() == raw)
}

pub(super) fn after_sign_in(query: &str) -> Option<String> {
    return_target(query, page_target)
}

pub(super) fn after_reauth(query: &str) -> Option<String> {
    return_target(query, |target| {
        page_target(target)
            || matches!(
                target,
                "/admin/overview"
                    | "/admin/pools"
                    | "/admin/payment-methods"
                    | "/admin/payments"
                    | "/admin/notifications"
                    | "/admin/operations"
            )
            || target
                .strip_prefix("/admin/customers/")
                .is_some_and(is_route_uuid)
    })
}

fn return_target(query: &str, allowed: impl FnOnce(&str) -> bool) -> Option<String> {
    if query.len() > 3500 {
        return None;
    }
    let mut pairs = form_urlencoded::parse(query.as_bytes());
    let (name, target) = pairs.next()?;
    (name == "return" && pairs.next().is_none() && allowed(&target)).then(|| target.into_owned())
}

fn invalid() -> Response {
    http::error(
        StatusCode::BAD_REQUEST,
        "invalid_filter",
        "Invalid usage filter.",
    )
}

async fn respond(value: Value) -> Response {
    match value.get("error").and_then(Value::as_str) {
        None => http::success(value),
        Some("invalid_filter") => invalid(),
        Some("cursor_unavailable") => http::error(
            StatusCode::BAD_REQUEST,
            "cursor_unavailable",
            "History cursor is no longer available.",
        ),
        Some("not_found") => http::not_found().await,
        _ => unavailable(),
    }
}

pub(super) async fn requests(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    list(&s, &h, raw, false).await
}

pub(super) async fn errors(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    list(&s, &h, raw, true).await
}

async fn list(s: &App, h: &HeaderMap, raw: Option<String>, errors: bool) -> http::ResponseResult {
    let owner = OwnerProjection::new(s, h)?;
    let f = http::parse_bounded_query::<Filter>(raw.as_deref(), 1024).map_err(|_| invalid())?;
    if f.issues.is_some() {
        return Err(invalid().into());
    }
    read(owner, f, errors, false).await
}

pub(super) async fn export(
    State(s): State<App>,
    h: HeaderMap,
    RawQuery(raw): RawQuery,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    let f = http::parse_bounded_query::<Filter>(raw.as_deref(), 1024).map_err(|_| invalid())?;
    if f.before.is_some() {
        return Err(invalid().into());
    }
    let issues = f.issues.unwrap_or(false);
    read(owner, f, issues, true).await
}

async fn read(
    owner: OwnerProjection<'_>,
    f: Filter,
    errors: bool,
    export: bool,
) -> http::ResponseResult {
    let _slot = if export {
        authorize_usage(&owner).await?;
        Some(http::usage_export::permit(None, http::usage_export::Format::Json).await?)
    } else {
        None
    };
    let statement = if export {
        db::current_installation_query!(closed
            "relay_hosted.owner_request_export($1,$4,$5,$6,$7,
                ROW($8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)::relay_hosted.owner_request_filter,$19)")
    } else {
        db::current_installation_query!(closed
            "relay_hosted.owner_request_page($1,$4,$5,$6,$7,
                ROW($8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)::relay_hosted.owner_request_filter,$19,$20)")
    };
    let view = owner
        .fetch(statement, |query| {
            let query = query
                .bind(f.hours)
                .bind(f.from_ms)
                .bind(f.to_ms)
                .bind(f.model)
                .bind(f.workspace_id)
                .bind(f.key_id)
                .bind(f.source_id)
                .bind(f.execution)
                .bind(f.accounting)
                .bind(f.stage)
                .bind(f.origin)
                .bind(f.category)
                .bind(f.severity)
                .bind(&f.code);
            if export {
                query.bind(errors)
            } else {
                query.bind(f.before).bind(errors)
            }
        })
        .await?;
    if export && view.get("error").is_none() {
        return http::usage_export::response(view, true);
    }
    if view["error"].as_str() == Some("report_too_large") {
        return Err(http::usage_export::too_large().into());
    }
    Ok(respond(view).await)
}

async fn check_updates(s: &App, h: &HeaderMap) -> http::ResponseResult<()> {
    authorize_usage(&OwnerProjection::new(s, h)?).await
}

async fn authorize_usage(owner: &OwnerProjection<'_>) -> http::ResponseResult<()> {
    owner
        .fetch_scalar::<bool>(
            db::current_installation_query!(closed "relay_hosted.owner_usage_signal($1,$4)"),
            std::convert::identity,
        )
        .await?;
    Ok(())
}

pub(super) async fn updates(
    State(s): State<App>,
    Extension(updates): Extension<Arc<http::UsageUpdates>>,
    h: HeaderMap,
) -> http::ResponseResult {
    check_updates(&s, &h).await?;
    updates.response(None, move || {
        let (s, h) = (s.clone(), h.clone());
        async move { check_updates(&s, &h).await }
    })
}

pub(super) async fn detail(
    State(s): State<App>,
    h: HeaderMap,
    Path(raw): Path<String>,
) -> http::ResponseResult {
    let owner = OwnerProjection::new(&s, &h)?;
    let Ok(id) = Uuid::parse_str(&raw) else {
        return Err(http::not_found().await.into());
    };
    let view = owner
        .fetch(
            db::current_installation_query!(closed "relay_hosted.owner_request_detail($1,$4,$5)"),
            |query| query.bind(id),
        )
        .await?;
    Ok(respond(view).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_sign_in_returns_only_to_canonical_owner_reads() {
        let target = "/admin/usage/requests/00000000-0000-4000-8000-000000000001?model=example%2Fa%3Afast&tab=errors";
        let wrap = |destination: &str| {
            form_urlencoded::Serializer::new(String::new())
                .append_pair("return", destination)
                .finish()
        };
        let query = wrap(target);
        assert_eq!(after_sign_in(&query).as_deref(), Some(target));
        assert_eq!(
            after_sign_in(&wrap("/admin/usage")).as_deref(),
            Some("/admin/usage")
        );
        assert_eq!(
            after_sign_in(&wrap("/admin/referrals")).as_deref(),
            Some("/admin/referrals")
        );
        assert_eq!(
            after_sign_in(&wrap("/admin/models")).as_deref(),
            Some("/admin/models")
        );
        assert_eq!(
            after_sign_in(&wrap("/admin/pools?tab=models")).as_deref(),
            Some("/admin/pools?tab=models")
        );
        assert_eq!(
            after_sign_in(&wrap("/admin/profile")).as_deref(),
            Some("/admin/profile")
        );
        assert!(after_sign_in(&format!("{query}&return=%2Fadmin%2Fusage")).is_none());
        for target in [
            "/admin/overview?tab=workers",
            "/admin/pools?tab=workers",
            "/admin/connections",
            "/admin/connections?tab=accounts",
            "/admin/connections?tab=api",
            "/admin/connections?tab=proxies",
            "/admin/connections?tab=automations",
            "/admin/connections?tab=trash",
        ] {
            assert_eq!(after_sign_in(&wrap(target)).as_deref(), Some(target));
            assert_eq!(after_reauth(&wrap(target)).as_deref(), Some(target));
        }
        for invalid in [
            "//other.example/admin/usage",
            "https://other.example/admin/usage",
            "/admin\\usage",
            "/admin/usage/requests/../usage",
            "/admin/usage/requests/not-an-id",
            "/admin/usage#next",
            "/admin/usage?tab=errors&tab=requests",
            "/admin/usage?hours=24&hours=168",
            "/admin/usage?model=%0A",
            "/admin/usage?model=a%23b",
            "/admin/usage?unexpected=value",
            "/admin/referrals?unexpected=value",
            "/admin/models?unexpected=value",
            "/admin/pools?tab=models&unexpected=value",
            "/admin/overview?tab=workers&unexpected=value",
            "/admin/pools?tab=models&tab=members",
            "/admin/connections?tab=api&tab=trash",
            "/admin/connections?tab=accounts&next=//other.example",
            "/admin/connections?tab=unknown",
            "/admin/profile?unexpected=value",
            "/admin/profile/../overview",
            "/app/usage",
        ] {
            assert!(after_sign_in(&wrap(invalid)).is_none(), "{invalid}");
        }
        assert!(
            after_sign_in(&wrap(&format!("/admin/usage?model={}", "x".repeat(1025)))).is_none()
        );
    }
}
