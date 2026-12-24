use super::*;

pub(super) fn confirmation(query: Option<&str>) -> Option<Uuid> {
    query
        .and_then(|query| query.strip_prefix("confirmation="))
        .and_then(|id| Uuid::try_parse(id).ok())
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/hosted/v1/account/login-methods", get(read))
        .route("/api/hosted/v1/account/login-methods/finish", post(finish))
}

#[derive(sqlx::FromRow)]
struct LinkStatus {
    methods: Vec<String>,
    fresh: bool,
    linking_open: bool,
}

pub(super) enum LinkError {
    SignedOut,
    Unavailable,
    Paused,
    RecentLogin,
    Conflict,
}

impl LinkError {
    pub(super) fn response(self) -> Response {
        match self {
            Self::SignedOut => denied(),
            Self::Unavailable => unavailable(),
            Self::Paused => service_paused(),
            Self::RecentLogin => recent_login(),
            Self::Conflict => conflict(),
        }
    }
}

async fn status(s: &App, auth: &CustomerCredential<'_>) -> Result<LinkStatus, LinkError> {
    auth.query_as("SELECT * FROM relay_hosted.read_customer_login_methods($1,$2,$3,$4)")
        .fetch_optional(&s.pool)
        .await
        .map_err(|_| LinkError::Unavailable)?
        .ok_or(LinkError::SignedOut)
}

pub(super) async fn check_begin(
    s: &App,
    auth: &CustomerCredential<'_>,
    method: ProofMethod,
) -> Result<(), LinkError> {
    let status = status(s, auth).await?;
    if !status.linking_open {
        return Err(LinkError::Paused);
    }
    if !status.fresh {
        return Err(LinkError::RecentLogin);
    }
    if status.methods.iter().any(|m| m == method.name()) {
        return Err(LinkError::Conflict);
    }
    Ok(())
}

async fn read(State(s): State<App>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    let auth = match credential_in_closed_setup(&s, &headers, false).await {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    match status(&s, &auth).await {
        Ok(status) => {
            let c = s.customer.as_ref().expect("customer credential");
            let pending = confirmation(query.as_deref()).and_then(|id| {
                c.confirmations
                    .pending_method(Action::Link, &headers, auth.session_tag(), id)
            });
            http::success(
                json!({"linked":status.methods,"recent_login":status.fresh,"pending":pending}),
            )
        }
        Err(error) => error.response(),
    }
}

async fn finish(State(s): State<App>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    let auth = match credential(&s, &headers, true) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    let c = s.customer.as_ref().expect("customer credential");
    let Some(ticket) = confirmation(query.as_deref()).and_then(|id| {
        c.confirmations
            .take(&headers, Action::Link, auth.session_tag(), id)
    }) else {
        return expired();
    };
    let result = ticket
        .fence
        .write(&s.pool, async |tx| {
            let outcome = auth
                .query_scalar::<String>(
                    "SELECT relay_hosted.link_customer_login_method($1,$2,$3,$4,$5,$6,$7,$8)",
                )
                .bind(ticket.method.name())
                .bind(ticket.proof.digest.as_slice())
                .bind(ticket.context.revision)
                .bind(ticket.context.deadline_ms)
                .fetch_one(&mut *tx)
                .await?;
            if outcome == "linked" {
                email::remember(tx, c.provider_id(), &ticket.proof).await?;
            }
            Ok(outcome)
        })
        .await;
    let mut response = match result.as_ref().map(|row| row.as_deref()) {
        Some(Ok("linked")) => http::success(json!({"linked":ticket.method.name()})),
        Some(Ok("recent_login")) => recent_login(),
        Some(Ok("conflict")) => conflict(),
        Some(Ok("denied")) | None => expired(),
        _ => unavailable(),
    };
    browser::set(&mut response, confirmation::COOKIE, None, 0);
    response
}

pub(super) fn conflict() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_login_method_conflict",
        "This sign-in method cannot be linked.",
    )
}

pub(super) fn recent_login() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_recent_login_required",
        "Sign in again before linking a method.",
    )
}

pub(super) fn expired() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_login_link_expired",
        "Start linking the sign-in method again.",
    )
}
