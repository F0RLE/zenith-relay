use super::*;
use crate::auth::{
    ProfileSignIn, SessionDevice, owner_can_use_profile_sign_in, owner_profile_tag,
    profile_second_factor,
};
use axum::extract::Request;
use serde::Deserialize;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/admin/profile", get(read).patch(name))
        .route("/api/hosted/v1/admin/profile/login-methods", get(methods))
        .route(
            "/api/hosted/v1/admin/profile/login-methods/finish",
            post(link),
        )
        .route(
            "/api/hosted/v1/admin/profile/login-methods/{method}",
            axum::routing::delete(unlink),
        )
        .route("/api/hosted/v1/admin/profile/sessions", get(sessions))
        .route(
            "/api/hosted/v1/admin/profile/sessions/{scope}/{id}",
            axum::routing::delete(end_session),
        )
        .route("/api/hosted/v1/admin/profile/cabinet", post(open_cabinet))
}

fn configured(s: &App) -> Option<&Customer> {
    s.customer.as_ref().filter(|c| !c.local_cabinet())
}

fn available_method(method: &str) -> bool {
    matches!(method, "google" | "telegram" | "email")
}

fn configured_methods(c: &Customer) -> impl Iterator<Item = String> + '_ {
    c.login_methods()
        .filter(|method| available_method(method) && (method != "email" || !c.email_preview()))
}

fn local_subject(c: &Customer) -> Option<&[u8]> {
    #[cfg(feature = "local-account-workspace")]
    return c.local_subject.as_ref().map(<[u8; 32]>::as_slice);
    #[cfg(not(feature = "local-account-workspace"))]
    {
        let _ = c;
        None
    }
}

async fn tag(s: &App, headers: &HeaderMap, mutation: bool) -> http::ResponseResult<hmac::Tag> {
    let tag = owner_profile_tag(s, headers, mutation)?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| unavailable())?;
    Ok(tag)
}

macro_rules! profile_query {
    ($s:ident, $tag:ident, $query:expr) => {
        $query
            .bind(&$s.origin)
            .bind($tag.as_ref())
            .bind($s.customer.as_ref().map(Customer::provider_id))
            .bind($s.customer.as_ref().map(Customer::binding))
            .bind($s.customer.as_ref().and_then(local_subject))
    };
}

async fn profile(s: &App, tag: &hmac::Tag) -> http::ResponseResult<serde_json::Value> {
    profile_query!(
        s,
        tag,
        sqlx::query_scalar::<_, Option<serde_json::Value>>(
            "SELECT relay_hosted.read_owner_profile($1,$2,$3,$4,$5)"
        )
    )
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(|| denied().into())
}

async fn read(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let tag = tag(&s, &headers, false).await?;
    let mut data = profile(&s, &tag).await?;
    let c = configured(&s);
    data["configured_methods"] = json!(
        c.into_iter()
            .flat_map(configured_methods)
            .collect::<Vec<_>>()
    );
    Ok(http::success(data))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    display_name: String,
}

async fn name(State(s): State<App>, req: Request) -> http::ResponseResult {
    let tag = tag(&s, req.headers(), true).await?;
    let invalid = || {
        http::error(
            StatusCode::BAD_REQUEST,
            "invalid_display_name",
            "Use up to 64 characters without control characters.",
        )
    };
    let body = crate::setup::credential::<Name>(req)
        .await
        .ok_or_else(invalid)?;
    let name = account::display_name(&body.display_name).map_err(|_| invalid())?;
    let saved = profile_query!(
        s,
        tag,
        sqlx::query_scalar::<_, bool>(
            "SELECT relay_hosted.set_owner_profile_name($1,$2,$3,$4,$5,$6)"
        )
    )
    .bind(name)
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?;
    if !saved {
        return Err(denied().into());
    }
    Ok(http::success(json!({"display_name":name})))
}

async fn sessions(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let tag = tag(&s, &headers, false).await?;
    SessionDevice::read(&headers)
        .record(&s.pool, &tag, true)
        .await;
    let current = customer_session(s.customer.as_ref(), &headers);
    let sessions = profile_query!(
        s,
        tag,
        sqlx::query_scalar::<_, Option<serde_json::Value>>(
            "SELECT relay_hosted.owner_profile_sessions($1,$2,$3,$4,$5,$6)"
        )
    )
    .bind(current.as_ref().map(hmac::Tag::as_ref))
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(denied)?;
    Ok(http::success(json!({"sessions":sessions})))
}

async fn end_session(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId((scope, id)): http::PathId<(String, Uuid)>,
) -> http::ResponseResult {
    let tag = tag(&s, &headers, true).await?;
    if !matches!(scope.as_str(), "owner" | "customer") {
        return Err(http::not_found().await.into());
    }
    let current = customer_session(s.customer.as_ref(), &headers);
    let ended = profile_query!(
        s,
        tag,
        sqlx::query_scalar::<_, Option<bool>>(
            "SELECT relay_hosted.end_profile_session($1,$2,$3,$4,$5,$6,$7,$8)"
        )
    )
    .bind(current.as_ref().map(hmac::Tag::as_ref))
    .bind(id)
    .bind(scope == "owner")
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(denied)?;
    Ok(http::success(json!({"ended":ended})))
}

async fn methods(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    let tag = tag(&s, &headers, false).await?;
    let c = configured(&s).ok_or_else(unavailable)?;
    let data = profile(&s, &tag).await?;
    let pending = linking::confirmation(query.as_deref()).and_then(|id| {
        c.confirmations
            .pending_method(Action::OwnerLink, &headers, &tag, id)
    });
    Ok(http::success(
        json!({"linked":data["linked"],"recent_login":data["recent_login"],"pending":pending}),
    ))
}

pub(super) async fn check_link(
    s: &App,
    headers: &HeaderMap,
    method: ProofMethod,
) -> http::ResponseResult<hmac::Tag> {
    if !configured(s).is_some_and(|c| configured_methods(c).any(|m| m == method.name())) {
        return Err(denied().into());
    }
    let tag = tag(s, headers, true).await?;
    let data = profile(s, &tag).await?;
    if data["linking_open"] != true {
        return Err(service_paused().into());
    }
    if data["recent_login"] != true {
        return Err(linking::recent_login().into());
    }
    if data["linked"]
        .as_array()
        .is_some_and(|m| m.iter().any(|v| v == method.name()))
    {
        return Err(linking::conflict().into());
    }
    Ok(tag)
}

async fn link(
    State(s): State<App>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> http::ResponseResult {
    let tag = tag(&s, &headers, true).await?;
    let c = configured(&s).ok_or_else(unavailable)?;
    let ticket = linking::confirmation(query.as_deref())
        .and_then(|id| c.confirmations.take(&headers, Action::OwnerLink, &tag, id))
        .ok_or_else(linking::expired)?;
    let outcome = ticket
        .fence
        .write(&s.pool, async |tx| {
            let result = sqlx::query_scalar::<_, String>(
                "SELECT relay_hosted.link_owner_profile_method($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            )
            .bind(&s.origin)
            .bind(tag.as_ref())
            .bind(c.provider_id())
            .bind(&c.realm.issuer)
            .bind(&c.realm.client_id)
            .bind(c.binding())
            .bind(ticket.method.name())
            .bind(ticket.proof.digest.as_slice())
            .bind(ticket.context.revision)
            .bind(ticket.context.deadline_ms)
            .bind(ticket.proof.display_name.as_deref())
            .fetch_one(&mut *tx)
            .await?;
            if result == "linked" {
                email::remember(tx, c.provider_id(), &ticket.proof).await?;
            }
            Ok(result)
        })
        .await;
    let mut response = match outcome.as_ref().map(|value| value.as_deref()) {
        Some(Ok("linked")) => http::success(json!({"linked":ticket.method.name()})),
        Some(Ok("recent_login")) => linking::recent_login(),
        Some(Ok("conflict")) => linking::conflict(),
        Some(Ok(_)) | None => linking::expired(),
        Some(Err(_)) => unavailable(),
    };
    browser::set(&mut response, confirmation::COOKIE, None, 0);
    Ok(response)
}

async fn unlink(
    State(s): State<App>,
    headers: HeaderMap,
    Path(method): Path<String>,
) -> http::ResponseResult {
    let tag = tag(&s, &headers, true).await?;
    if !available_method(&method) {
        return Err(http::not_found().await.into());
    }
    let result = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.unlink_owner_profile_method($1,$2,$3)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .bind(&method)
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?;
    match result.as_str() {
        "recent_login" => Err(linking::recent_login().into()),
        "session_ended" | "unlinked" => Ok(http::success(
            json!({"session_ended":result=="session_ended"}),
        )),
        _ => Err(denied().into()),
    }
}

async fn sign_in_context(
    s: &App,
    c: &Customer,
    method: Option<&str>,
    proof: Option<&[u8]>,
) -> sqlx::Result<Vec<ProfileSignIn>> {
    if !owner_can_use_profile_sign_in(s) {
        return Ok(Vec::new());
    }
    sqlx::query_as("SELECT * FROM relay_hosted.owner_profile_sign_in($1,$2,$3,$4,$5)")
        .bind(&s.origin)
        .bind(c.provider_id())
        .bind(c.binding())
        .bind(method)
        .bind(proof)
        .fetch_all(&s.pool)
        .await
}

pub(crate) async fn public_methods(State(s): State<App>) -> http::ResponseResult {
    let mut methods = Vec::new();
    if let Some(c) = configured(&s) {
        db::closed_setup(&s.pool, &s.origin)
            .await
            .map_err(|_| unavailable())?;
        let configured: Vec<_> = configured_methods(c).collect();
        methods = sign_in_context(&s, c, None, None)
            .await
            .map_err(|_| unavailable())?
            .into_iter()
            .map(|i| i.method)
            .filter(|m| configured.contains(m))
            .collect();
    }
    Ok(http::success(json!({"methods":methods})))
}

pub(super) async fn check_sign_in(s: &App, c: &Customer, method: &str) -> http::ResponseResult<()> {
    if !configured_methods(c).any(|m| m == method)
        || sign_in_context(s, c, Some(method), None)
            .await
            .map_err(|_| unavailable())?
            .is_empty()
    {
        return Err(denied().into());
    }
    Ok(())
}

pub(super) async fn sign_in(
    s: &App,
    c: &Customer,
    method: ProofMethod,
    proof: VerifiedProof,
    fence: Fence,
) -> Response {
    let Some(Ok(mut sign_in)) = fence
        .run(sign_in_context(
            s,
            c,
            Some(method.name()),
            Some(&proof.digest),
        ))
        .await
    else {
        return problem();
    };
    let Some(response) = sign_in
        .pop()
        .and_then(|login| profile_second_factor(s, login))
    else {
        return problem();
    };
    if !response.status().is_success() {
        return problem();
    }
    let mut redirect = Redirect::to("/admin/login?identity=profile-code").into_response();
    for value in response.headers().get_all(header::SET_COOKIE) {
        redirect
            .headers_mut()
            .append(header::SET_COOKIE, value.clone());
    }
    redirect
}

pub(super) fn problem() -> Response {
    Redirect::to("/admin/login?identity=failed").into_response()
}

fn customer_session(c: Option<&Customer>, headers: &HeaderMap) -> Option<hmac::Tag> {
    Some(c?.tag(b"customer-session-v1", &browser::cookie(headers, SESSION)?))
}

async fn open_cabinet(State(s): State<App>, headers: HeaderMap) -> http::ResponseResult {
    let owner = tag(&s, &headers, true).await?;
    let c = s.customer.as_ref().ok_or_else(unavailable)?;
    let token = browser::random().ok_or_else(unavailable)?;
    let session = c.tag(b"customer-session-v1", &token);
    let subject = c.tag(b"owner-private-customer-profile-v1", &token);
    let current = customer_session(Some(c), &headers);
    let outcome = sqlx::query_scalar::<_, Option<String>>(
        "SELECT relay_hosted.open_owner_customer_profile($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(&s.origin)
    .bind(owner.as_ref())
    .bind(c.provider_id())
    .bind(&c.realm.issuer)
    .bind(&c.realm.client_id)
    .bind(c.binding())
    .bind(session.as_ref())
    .bind(c.browser_instance)
    .bind(c.totp_challenge_tag(&token).as_ref())
    .bind(current.as_ref().map(hmac::Tag::as_ref))
    .bind(local_subject(c))
    .bind(subject.as_ref())
    .fetch_one(&s.pool)
    .await
    .map_err(|_| unavailable())?;
    let mut response = http::success(json!({"outcome":outcome}));
    match outcome.as_deref() {
        Some("signed_in") => {
            SessionDevice::read(&headers)
                .record(&s.pool, &session, false)
                .await;
            browser::set(&mut response, SESSION, Some(&token), 8 * 3600);
        }
        Some("totp") => {
            browser::set(&mut response, SESSION, None, 0);
            browser::set(&mut response, totp::CHALLENGE, Some(&token), 180);
        }
        Some("existing" | "another_account" | "not_linked" | "unavailable") => {}
        _ => return Err(denied().into()),
    }
    Ok(response)
}
