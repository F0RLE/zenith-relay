use super::{Admin, OwnerCookie, denied, hmac, unavailable};
use crate::{db, http};
use axum::{http::HeaderMap, response::Response};
use serde_json::Value;
use sqlx::{
    FromRow, Postgres,
    postgres::{PgArguments, PgRow},
    query::QueryScalar,
};
use uuid::Uuid;

type Query<'q, T = Value> = QueryScalar<'q, Postgres, Option<T>, PgArguments>;

pub(super) struct OwnerProjection<'a> {
    state: &'a http::StateData,
    pub(super) admin: &'a Admin,
    tag: hmac::Tag,
}

impl<'a> OwnerProjection<'a> {
    pub(super) fn new(
        state: &'a http::StateData,
        headers: &HeaderMap,
    ) -> http::ResponseResult<Self> {
        let cookie = OwnerCookie::read(state, headers).map_err(|_| denied())?;
        Ok(Self {
            state,
            admin: cookie.admin,
            tag: cookie.session_tag(),
        })
    }

    pub(super) fn tag(&self) -> &hmac::Tag {
        &self.tag
    }

    pub(super) async fn fetch<'q>(
        &'q self,
        statement: &'static str,
        bind: impl FnOnce(Query<'q>) -> Query<'q>,
    ) -> http::ResponseResult<Value> {
        self.fetch_scalar(statement, bind).await
    }

    pub(super) async fn source_response(
        &self,
        statement: &'static str,
        source: Uuid,
    ) -> http::ResponseResult {
        let view = self.fetch(statement, |query| query.bind(source)).await?;
        if view.get("source_id").is_none() {
            return Err(http::not_found().await.into());
        }
        Ok(http::success(view))
    }

    pub(super) async fn fetch_scalar<'q, T: Send + Unpin>(
        &'q self,
        statement: &'static str,
        bind: impl FnOnce(Query<'q, T>) -> Query<'q, T>,
    ) -> http::ResponseResult<T>
    where
        (Option<T>,): for<'r> FromRow<'r, PgRow>,
    {
        required(scalar(self.state, &self.tag, statement, bind).await)
    }
}

pub(super) async fn read_mode(
    state: &http::StateData,
    tag: &hmac::Tag,
) -> sqlx::Result<Option<String>> {
    scalar(
        state,
        tag,
        db::current_installation_query!(closed "relay_hosted.read_admin_overview($1,$4)"),
        std::convert::identity,
    )
    .await
}

pub(super) async fn session_window(
    state: &http::StateData,
    tag: &hmac::Tag,
    activity: bool,
) -> sqlx::Result<Option<Value>> {
    scalar(
        state,
        tag,
        db::current_installation_query!(closed "relay_hosted.owner_session_window($1,$4,$5)"),
        |q| q.bind(activity),
    )
    .await
}

/// A missing installation row is an error; SQL NULL means the session was denied.
pub(super) async fn scalar<'q, T: Send + Unpin>(
    state: &'q http::StateData,
    tag: &'q hmac::Tag,
    statement: &'static str,
    bind: impl FnOnce(Query<'q, T>) -> Query<'q, T>,
) -> sqlx::Result<Option<T>>
where
    (Option<T>,): for<'r> FromRow<'r, PgRow>,
{
    // $1–$3 identify the installation; $4 is the owner session tag.
    let query = db::installation_scalar(&state.origin, statement).bind(tag.as_ref());
    bind(query).fetch_one(&state.pool).await
}

pub(super) fn required<T>(result: sqlx::Result<Option<T>>) -> http::ResponseResult<T> {
    result
        .map_err(|_| unavailable())?
        .ok_or_else(|| denied().into())
}

pub(super) async fn owner_projection(
    state: &http::StateData,
    headers: &HeaderMap,
    statement: &'static str,
    reject_query: Option<fn() -> Response>,
) -> Response {
    owner_projection_value(state, headers, statement, reject_query)
        .await
        .map_or_else(http::Rejection::into_response, http::success)
}

pub(super) async fn owner_projection_value(
    state: &http::StateData,
    headers: &HeaderMap,
    statement: &'static str,
    reject_query: Option<fn() -> Response>,
) -> http::ResponseResult<Value> {
    let owner = OwnerProjection::new(state, headers)?;
    if let Some(reject) = reject_query {
        return Err(reject().into());
    }
    owner.fetch(statement, std::convert::identity).await
}
