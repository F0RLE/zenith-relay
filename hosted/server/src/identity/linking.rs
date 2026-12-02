use super::*;
use std::{collections::HashMap, sync::Mutex};

const TICKET: &str = "__Host-relay_customer_link";
const TICKET_LIFE: Duration = Duration::from_secs(60);
const MAX_TICKETS: usize = 64;

#[derive(Default)]
pub(super) struct Links(Mutex<HashMap<[u8; 32], Ticket>>);

struct Ticket {
    confirmation: Uuid,
    method: ProofMethod,
    session: hmac::Tag,
    context: LoginContext,
    until: Instant,
    subject: [u8; 32],
}

impl Ticket {
    fn matches(&self, session: &hmac::Tag, confirmation: Uuid) -> bool {
        self.confirmation == confirmation
            && self.until > Instant::now()
            && bool::from(self.session.as_ref().ct_eq(session.as_ref()))
    }
}

impl Links {
    pub(super) fn verified(
        &self,
        method: ProofMethod,
        session: hmac::Tag,
        context: LoginContext,
        attempt_end: Instant,
        subject: [u8; 32],
    ) -> Response {
        let Some(token) = browser::random() else {
            return redirect("unavailable");
        };
        let now = Instant::now();
        let mut entries = self.0.lock().unwrap();
        entries.retain(|_, ticket| ticket.until > now);
        let until = attempt_end.min(now + TICKET_LIFE);
        if entries.len() >= MAX_TICKETS || until <= now {
            return redirect("unavailable");
        }
        let confirmation = Uuid::new_v4();
        entries.insert(
            *token,
            Ticket {
                confirmation,
                method,
                session,
                context,
                until,
                subject,
            },
        );
        // The URL selects the proof shown in this tab; only the cookie and original session authorize it.
        let mut response = Redirect::to(&format!(
            "/app/profile?login_link=finish&link_confirmation={confirmation}#security"
        ))
        .into_response();
        browser::set(
            &mut response,
            TICKET,
            Some(&token),
            TICKET_LIFE.as_secs() as u32,
        );
        response
    }

    pub(super) fn clear(&self, headers: &HeaderMap, response: &mut Response) {
        if let Some(token) = browser::cookie(headers, TICKET) {
            self.0.lock().unwrap().remove(&*token);
            browser::set(response, TICKET, None, 0);
        }
    }

    fn pending(
        &self,
        headers: &HeaderMap,
        session: &hmac::Tag,
        confirmation: Uuid,
    ) -> Option<&'static str> {
        let token = browser::cookie(headers, TICKET)?;
        self.0
            .lock()
            .unwrap()
            .get(&*token)
            .filter(|ticket| ticket.matches(session, confirmation))
            .map(|ticket| ticket.method.name())
    }

    fn take(&self, headers: &HeaderMap, session: &hmac::Tag, confirmation: Uuid) -> Option<Ticket> {
        let token = browser::cookie(headers, TICKET)?;
        let mut entries = self.0.lock().unwrap();
        if !entries
            .get(&*token)
            .is_some_and(|ticket| ticket.matches(session, confirmation))
        {
            return None;
        }
        entries.remove(&*token)
    }
}

fn confirmation(query: Option<&str>) -> Option<Uuid> {
    query
        .and_then(|query| query.strip_prefix("confirmation="))
        .and_then(|id| Uuid::try_parse(id).ok())
}

pub(super) fn redirect(result: &str) -> Response {
    Redirect::to(&format!("/app/profile?login_link={result}#security")).into_response()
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
            let links = &s.customer.as_ref().expect("customer credential").links;
            let pending = confirmation(query.as_deref())
                .and_then(|id| links.pending(&headers, auth.session_tag(), id));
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
    let links = &s.customer.as_ref().expect("customer credential").links;
    let Some(ticket) =
        confirmation(query.as_deref()).and_then(|id| links.take(&headers, auth.session_tag(), id))
    else {
        return expired();
    };
    let result = auth
        .query_scalar::<String>(
            "SELECT relay_hosted.link_customer_login_method($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(ticket.method.name())
        .bind(ticket.subject.as_slice())
        .bind(ticket.context.revision)
        .bind(ticket.context.deadline_ms)
        .fetch_one(&s.pool)
        .await;
    let mut response = match result.as_deref() {
        Ok("linked") => http::success(json!({"linked":ticket.method.name()})),
        Ok("recent_login") => recent_login(),
        Ok("conflict") => conflict(),
        Ok("denied") => expired(),
        _ => unavailable(),
    };
    browser::set(&mut response, TICKET, None, 0);
    response
}

fn conflict() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_login_method_conflict",
        "This sign-in method cannot be linked.",
    )
}

fn recent_login() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_recent_login_required",
        "Sign in again before linking a method.",
    )
}

fn expired() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "customer_login_link_expired",
        "Start linking the sign-in method again.",
    )
}
