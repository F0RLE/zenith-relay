use super::{Customer, SESSION, denied, forbidden, unavailable};
use crate::{auth::browser, db, http};
use axum::{http::HeaderMap, response::Response};
use ring::hmac;
use serde_json::{Value, json};
use sqlx::{
    FromRow, Postgres,
    postgres::{PgArguments, PgRow},
    query::{QueryAs, QueryScalar},
};
use uuid::Uuid;

pub(crate) struct CustomerCredential<'a> {
    origin: &'a str,
    provider: Uuid,
    binding: &'a [u8],
    session: hmac::Tag,
}

// This triplet follows the origin and, for guarded reads, the migration history.
macro_rules! bind_customer_session {
    ($credential:ident, $query:expr) => {
        $query
            .bind($credential.provider)
            .bind($credential.binding)
            .bind($credential.session.as_ref())
    };
}

impl<'a> CustomerCredential<'a> {
    pub(super) fn new(origin: &'a str, customer: &'a Customer, token: &browser::Token) -> Self {
        Self {
            origin,
            provider: customer.provider_id(),
            binding: customer.binding(),
            session: customer.tag(b"customer-session-v1", token),
        }
    }

    pub(crate) fn session_tag(&self) -> &hmac::Tag {
        &self.session
    }

    pub(crate) fn query_as<'q, T>(
        &'q self,
        statement: &'static str,
    ) -> QueryAs<'q, Postgres, T, PgArguments>
    where
        T: for<'r> FromRow<'r, PgRow>,
    {
        bind_customer_session!(self, sqlx::query_as(statement).bind(self.origin))
    }

    pub(crate) fn query_scalar<'q, T>(
        &'q self,
        statement: &'static str,
    ) -> QueryScalar<'q, Postgres, T, PgArguments>
    where
        (T,): for<'r> FromRow<'r, PgRow>,
    {
        bind_customer_session!(self, sqlx::query_scalar(statement).bind(self.origin))
    }

    /// Uses `current_installation_query!(closed ...)` and `fetch_one`: no row
    /// means the installation is unavailable, while SQL NULL denies the session.
    pub(crate) fn closed_read<'q>(
        &'q self,
        statement: &'static str,
    ) -> QueryScalar<'q, Postgres, Option<Value>, PgArguments> {
        bind_customer_session!(self, db::installation_scalar(self.origin, statement))
    }
}

pub(crate) enum CustomerAccessError {
    SignedOut,
    Forbidden,
    Unavailable,
}

impl CustomerAccessError {
    pub(crate) fn response(self) -> Response {
        match self {
            Self::SignedOut => denied(),
            Self::Forbidden => forbidden(),
            Self::Unavailable => unavailable(),
        }
    }
}

pub(crate) fn credential<'a>(
    s: &'a http::StateData,
    headers: &HeaderMap,
    mutation: bool,
) -> Result<CustomerCredential<'a>, CustomerAccessError> {
    let c = s.customer.as_ref().ok_or(CustomerAccessError::SignedOut)?;
    let token = browser::cookie(headers, SESSION).ok_or(CustomerAccessError::SignedOut)?;
    if mutation && (!browser::same_origin(headers, &s.origin) || !c.csrf_matches(headers, &token)) {
        return Err(CustomerAccessError::Forbidden);
    }
    Ok(CustomerCredential::new(&s.origin, c, &token))
}

pub(crate) async fn credential_in_closed_setup<'a>(
    s: &'a http::StateData,
    headers: &HeaderMap,
    mutation: bool,
) -> Result<CustomerCredential<'a>, CustomerAccessError> {
    let auth = credential(s, headers, mutation)?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| CustomerAccessError::Unavailable)?;
    Ok(auth)
}

pub(crate) async fn read_collection(
    s: &http::StateData,
    headers: &HeaderMap,
    statement: &'static str,
    key: &'static str,
) -> Response {
    let auth = match credential(s, headers, false) {
        Ok(auth) => auth,
        Err(error) => return error.response(),
    };
    match auth.closed_read(statement).fetch_one(&s.pool).await {
        Ok(Some(rows)) => http::success(json!({key: rows})),
        Ok(None) => denied(),
        Err(_) => unavailable(),
    }
}
