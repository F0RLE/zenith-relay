use super::{App, CustomerCredential, SESSION, credential, denied, unavailable};
use crate::{
    auth::{browser, owner_session_active},
    db, http,
};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, patch},
};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/account", get(read))
        .route("/api/hosted/v1/account/setup", get(first_setup))
        .route("/api/hosted/v1/account/profile", patch(update))
}

async fn first_setup(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let auth = credential(&s, &headers, false)?;
    let state: serde_json::Value = auth
        .closed_read(
            &s.pool,
            db::current_installation_query!(closed "relay_hosted.customer_first_setup($1,$4,$5,$6)"),
            std::convert::identity,
        )
        .await?;
    Ok(http::success(state))
}

#[derive(sqlx::FromRow)]
struct Account {
    workspace_id: Uuid,
    available: i64,
    reserved: i64,
    refund_reserved: i64,
    mode: String,
    display_name: Option<String>,
    email_name: Option<String>,
    login_method: Option<String>,
    api_enabled: bool,
}

async fn read(State(s): State<App>, headers: HeaderMap) -> Response {
    let (Some(c), Some(token)) = (&s.customer, browser::cookie(&headers, SESSION)) else {
        return denied();
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let auth = CustomerCredential::new(&s.origin, c, &token);
    let result = auth
        .query_as::<Account>(
            "SELECT a.*,relay_hosted.customer_api_enabled($1) AS api_enabled \
             FROM relay_hosted.customer_account_snapshot($1,$2,$3,$4) a",
        )
        .fetch_optional(&s.pool)
        .await;
    match result {
        Ok(Some(a)) => http::success(json!({
            "workspace_id": a.workspace_id,
            "csrf_token": hex::encode(c.tag(b"customer-csrf-v1", &token)),
            "service_mode": a.mode,
            "api_enabled": a.api_enabled,
            "owner_session_active": owner_session_active(&s, &headers).await,
            "display_name": a.display_name,
            "email_name": a.email_name,
            "password_reset_url": c.password_reset_url(a.login_method.as_deref()),
            "wallet": {
                "currency": "USD", "precision": 6,
                "available_micro_usd": a.available.to_string(),
                "reserved_micro_usd": a.reserved.to_string(),
                "refund_reserved_micro_usd": a.refund_reserved.to_string(),
                "inference_reserved_micro_usd": (a.reserved - a.refund_reserved).to_string()
            }
        })),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileUpdate {
    display_name: String,
}

pub(super) fn display_name(raw: &str) -> Result<Option<&str>, ()> {
    if raw.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    }) {
        return Err(());
    }
    let name = raw.trim();
    if name.chars().take(65).count() > 64 {
        return Err(());
    }
    Ok((!name.is_empty()).then_some(name))
}

pub(super) fn email_display_name(email: &str) -> Option<&str> {
    let (name, domain) = email.split_once('@')?;
    if domain.is_empty()
        || domain.contains('@')
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    display_name(name).ok().flatten()
}

async fn update(State(s): State<App>, request: Request) -> Response {
    let auth = match credential(&s, request.headers(), true) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    let invalid = || {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_display_name",
            "Use up to 64 characters without control characters.",
        )
    };
    let Some(body) = crate::setup::credential::<ProfileUpdate>(request).await else {
        return invalid();
    };
    let Ok(name) = display_name(&body.display_name) else {
        return invalid();
    };
    if db::closed_setup(&s.pool, &s.origin).await.is_err() {
        return unavailable();
    }
    let result = auth
        .query_scalar::<bool>("SELECT relay_hosted.set_customer_display_name($1,$2,$3,$4,$5)")
        .bind(name)
        .fetch_one(&s.pool)
        .await;
    match result {
        Ok(true) => http::success(json!({"display_name": name})),
        Ok(false) => denied(),
        Err(_) => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use super::display_name;

    #[test]
    fn profile_names_allow_unicode_but_not_control_characters() {
        assert_eq!(display_name("　Алекс 李 "), Ok(Some("Алекс 李")));
        assert_eq!(display_name("  "), Ok(None));
        assert!(display_name(&"李".repeat(64)).is_ok());
        assert!(display_name(&"李".repeat(65)).is_err());
        for raw in ["\nAlex", "A\u{202e}B", "A\u{2066}B", "A\u{2028}B", "A\0B"] {
            assert!(display_name(raw).is_err());
        }
    }
}
