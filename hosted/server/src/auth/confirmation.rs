use super::{
    Admin, App, Duration, OwnerMutationError, denied, hmac, owner_mutation, owner_mutation_context,
    totp, unavailable,
};
use crate::{db, http, setup};
use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use sqlx::{
    FromRow, Postgres,
    postgres::{PgArguments, PgRow},
    query::QueryScalar,
};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::Mutex,
    time::Instant,
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const LIFE: Duration = Duration::from_secs(180);
const START_LIMIT: usize = 24;
const FRESH_REQUIRED: &str = "fresh_required";

pub(super) struct Attempts<T>(Mutex<Book<T>>);

struct Book<T> {
    pending: HashMap<Uuid, (Context, T)>,
    starts: VecDeque<Instant>,
}

impl<T> Default for Attempts<T> {
    fn default() -> Self {
        Self(Mutex::new(Book {
            pending: HashMap::new(),
            starts: VecDeque::new(),
        }))
    }
}

impl<T> Attempts<T> {
    pub(super) fn reserve(&self, now: Instant) -> bool {
        let mut book = self.0.lock().unwrap();
        book.pending.retain(|_, (c, _)| c.until > now);
        while book.starts.front().is_some_and(|t| *t + LIFE <= now) {
            book.starts.pop_front();
        }
        if book.starts.len() >= START_LIMIT {
            return false;
        }
        book.starts.push_back(now);
        true
    }

    pub(super) fn issue(&self, ctx: Context, step: T) -> Uuid {
        let id = Uuid::new_v4();
        self.retain(id, ctx, step);
        id
    }

    fn retain(&self, id: Uuid, ctx: Context, step: T) {
        let now = Instant::now();
        let mut book = self.0.lock().unwrap();
        book.pending.retain(|_, (c, _)| c.until > now);
        if ctx.until > now {
            book.pending.insert(id, (ctx, step));
        }
    }

    pub(super) fn take(&self, id: Uuid, tag: &hmac::Tag, now: Instant) -> Option<(Context, T)> {
        let mut book = self.0.lock().unwrap();
        let (ctx, _) = book.pending.get(&id)?;
        if !ctx.matches_session(tag) {
            return None;
        }
        book.pending.remove(&id).filter(|(ctx, _)| ctx.until > now)
    }
}

pub(super) struct CodeAttempt<T> {
    pub(super) state: T,
    checks: totp::CodeChecks,
}

pub(super) type CodeAttempts<T> = Attempts<CodeAttempt<T>>;

impl<T> CodeAttempts<T> {
    pub(super) fn issue_code(&self, ctx: Context, state: T) -> Uuid {
        self.issue(
            ctx,
            CodeAttempt {
                state,
                checks: totp::CodeChecks::default(),
            },
        )
    }

    pub(super) fn reject_code(
        &self,
        id: Uuid,
        ctx: Context,
        mut attempt: CodeAttempt<T>,
    ) -> Response {
        if !attempt.checks.retry_after_failure() {
            return totp::limited();
        }
        self.retain(id, ctx, attempt);
        totp::invalid()
    }
}

pub(super) struct Context {
    pub(super) tag: hmac::Tag,
    pub(super) owner: Uuid,
    pub(super) deadline_ms: i64,
    until: Instant,
}

impl Context {
    pub(super) fn session(tag: hmac::Tag, owner: Uuid, deadline_ms: i64, now: Instant) -> Self {
        Self {
            tag,
            owner,
            deadline_ms,
            until: now + LIFE,
        }
    }

    fn matches_session(&self, tag: &hmac::Tag) -> bool {
        bool::from(self.tag.as_ref().ct_eq(tag.as_ref()))
    }

    pub(super) fn timeout(&self) -> Option<u32> {
        let millis = self
            .until
            .saturating_duration_since(Instant::now())
            .as_millis();
        (millis > 0).then_some(millis.min(120_000) as u32)
    }
}

pub(super) struct Pending<T> {
    command: T,
    factor: Option<Uuid>,
    code_required: bool,
}

pub(super) trait OwnerAction {
    fn audit(&self) -> (&'static str, Option<Uuid>);
}

pub(super) type CommandAttempts<T> = CodeAttempts<Pending<T>>;

/// A pending command has one store for both issuance and verification.
pub(super) trait StoredAction: OwnerAction + Sized {
    fn attempts(admin: &Admin) -> &CommandAttempts<Self>;
}

pub(super) struct Approval {
    id: Uuid,
    context: Context,
}

impl Approval {
    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    pub(super) fn context(&self) -> &Context {
        &self.context
    }

    pub(super) fn matches_session(&self, tag: &hmac::Tag) -> bool {
        self.context.matches_session(tag)
    }
}

pub(super) type ChangeQuery<'q, T = String> = QueryScalar<'q, Postgres, T, PgArguments>;

pub(super) enum Execution<'a> {
    Session(&'a hmac::Tag),
    Confirmed(&'a Approval),
}

impl<'a> Execution<'a> {
    pub(super) fn query<'q, T>(
        self,
        origin: &'q str,
        statement: &'static str,
        bind: impl FnOnce(ChangeQuery<'q, T>) -> ChangeQuery<'q, T>,
    ) -> ChangeQuery<'q, T>
    where
        'a: 'q,
        (T,): for<'r> FromRow<'r, PgRow>,
    {
        let (tag, approval) = match self {
            Self::Session(tag) => (tag, None),
            Self::Confirmed(approval) => (&approval.context.tag, Some(approval)),
        };
        let query = sqlx::query_scalar(statement)
            .bind(origin)
            .bind(tag.as_ref());
        // Some SQL functions reserve the four former passkey fields.
        bind(query)
            .bind(approval.map(|a| a.id.as_bytes().as_slice()))
            .bind(None::<i64>)
            .bind(None::<i64>)
            .bind(None::<bool>)
            .bind(None::<bool>)
            .bind(approval.map(|a| a.context.deadline_ms))
    }
}

pub(super) enum VerifyError {
    Session(OwnerMutationError),
    Expired,
    Response(http::Rejection),
}

impl IntoResponse for VerifyError {
    fn into_response(self) -> Response {
        match self {
            Self::Session(error) => error.response(),
            Self::Expired => expired(),
            Self::Response(response) => response.into_response(),
        }
    }
}

pub(super) async fn prepare_path_change<I: DeserializeOwned, T>(
    s: &App,
    id: &str,
    req: Request,
    parse: impl FnOnce(Uuid, I) -> Option<T>,
    invalid: fn() -> Response,
) -> http::ResponseResult<(hmac::Tag, T)> {
    prepare_closed_change(s, req, |req| async move {
        let Ok(id) = id.parse::<Uuid>() else {
            return Err(http::not_found().await);
        };
        setup::credential(req)
            .await
            .and_then(|body| parse(id, body))
            .ok_or_else(invalid)
    })
    .await
}

/// Validate owner proof before reading the body, then fence the installation.
pub(super) async fn prepare_closed_change<T, F>(
    s: &App,
    req: Request,
    parse: impl FnOnce(Request) -> F,
) -> http::ResponseResult<(hmac::Tag, T)>
where
    F: Future<Output = Result<T, Response>>,
{
    let tag = owner_mutation(s, req.headers()).map_err(OwnerMutationError::response)?;
    let change = parse(req).await?;
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| unavailable())?;
    Ok((tag, change))
}

pub(super) async fn start<T: StoredAction>(s: &App, tag: hmac::Tag, command: T) -> Response {
    let admin = s.auth.as_ref().expect("authenticated");
    let attempts = T::attempts(admin);
    let (ctx, factor, recent) = match action_context(s, tag).await {
        Ok(context) => context,
        Err(response) => return response.into_response(),
    };
    if !attempts.reserve(Instant::now()) {
        return totp::limited();
    }
    let code_required = !recent;
    let confirmation_id = attempts.issue_code(
        ctx,
        Pending {
            command,
            factor,
            code_required,
        },
    );
    let method = if code_required {
        "totp"
    } else {
        "recent_verification"
    };
    http::success(json!({"confirmation_id":confirmation_id,"method":method}))
}

pub(super) async fn action_context(
    s: &App,
    tag: hmac::Tag,
) -> http::ResponseResult<(Context, Option<Uuid>, bool)> {
    let (owner, factor, deadline, recent) = sqlx::query_as::<_, (Uuid, Option<Uuid>, i64, bool)>(
        "SELECT * FROM relay_hosted.owner_action_context($1,$2)",
    )
    .bind(&s.origin)
    .bind(tag.as_ref())
    .fetch_optional(&s.pool)
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(denied)?;
    if factor.is_none() && !recent {
        return Err(sign_in_required().into());
    }
    if factor.is_some() && !s.auth.as_ref().is_some_and(|admin| admin.totp.is_some()) {
        return Err(unavailable().into());
    }
    Ok((
        Context::session(tag, owner, deadline, Instant::now()),
        factor,
        recent,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeProof {
    code: Option<totp::Code>,
}

pub(super) async fn verify<T: StoredAction>(
    s: &App,
    id: &str,
    req: Request,
) -> Result<(T, Approval), VerifyError> {
    let (admin, tag) = owner_mutation_context(s, req.headers()).map_err(VerifyError::Session)?;
    let id = Uuid::parse_str(id).map_err(|_| VerifyError::Expired)?;
    let attempts = T::attempts(admin);
    let (ctx, attempt) = attempts
        .take(id, &tag, Instant::now())
        .ok_or(VerifyError::Expired)?;
    let retry = |ctx, attempt| VerifyError::Response(attempts.reject_code(id, ctx, attempt).into());
    let pending = &attempt.state;
    let Some(proof) = setup::credential::<CodeProof>(req).await else {
        return Err(retry(ctx, attempt));
    };
    db::closed_setup(&s.pool, &s.origin)
        .await
        .map_err(|_| VerifyError::Response(unavailable().into()))?;
    let step = match (pending.code_required, pending.factor, proof.code.as_ref()) {
        (true, Some(factor), Some(code)) => {
            let key = admin
                .totp
                .as_ref()
                .ok_or_else(|| VerifyError::Response(unavailable().into()))?;
            if totp::settings(s, &ctx.tag)
                .await
                .map_err(VerifyError::Response)?
                != Some(factor)
            {
                return Err(VerifyError::Expired);
            }
            match totp::check_current(s, key, ctx.owner, factor, code)
                .await
                .map_err(VerifyError::Response)?
            {
                Some(step) => Some(step),
                None => return Err(retry(ctx, attempt)),
            }
        }
        (false, _, None) => None,
        _ => return Err(retry(ctx, attempt)),
    };
    let approval_id = match issue(s, &ctx, pending.factor, step, pending.command.audit()).await {
        Ok(id) => id,
        Err(response) if response.status() == StatusCode::BAD_REQUEST => {
            return Err(retry(ctx, attempt));
        }
        Err(response) => return Err(VerifyError::Response(response)),
    };
    Ok((
        attempt.state.command,
        Approval {
            id: approval_id,
            context: ctx,
        },
    ))
}

pub(super) async fn issue(
    s: &App,
    ctx: &Context,
    factor: Option<Uuid>,
    step: Option<i64>,
    audit: (&'static str, Option<Uuid>),
) -> http::ResponseResult<Uuid> {
    if ctx.timeout().is_none() {
        return Err(expired().into());
    }
    let id = Uuid::new_v4();
    let result = sqlx::query_scalar::<_, String>(
        "SELECT relay_hosted.issue_owner_action($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(&s.origin)
    .bind(ctx.tag.as_ref())
    .bind(ctx.owner)
    .bind(id)
    .bind(ctx.deadline_ms)
    .bind(factor)
    .bind(step)
    .bind(audit.0)
    .bind(audit.1)
    .fetch_one(&s.pool)
    .await;
    match result.as_deref() {
        Ok("issued") => Ok(id),
        Ok("denied") => Err(denied().into()),
        Ok("invalid_code") => Err(totp::invalid().into()),
        Ok("expired") => Err(expired().into()),
        Ok("sign_in_required" | "totp_required") => Err(sign_in_required().into()),
        _ => Err(unavailable().into()),
    }
}

pub(super) struct Outcome<R> {
    result: sqlx::Result<R>,
    fresh_required: bool,
}

impl<R> Outcome<R> {
    pub(super) fn with_code(
        result: sqlx::Result<R>,
        code: impl FnOnce(&R) -> Option<&str>,
    ) -> Self {
        let fresh_required = result.as_ref().ok().and_then(code) == Some(FRESH_REQUIRED);
        Self {
            result,
            fresh_required,
        }
    }

    fn needs_confirmation(&self, submission: Submission) -> bool {
        submission == Submission::Options && self.fresh_required
    }
}

impl From<sqlx::Result<String>> for Outcome<String> {
    fn from(result: sqlx::Result<String>) -> Self {
        Self::with_code(result, |code| Some(code.as_str()))
    }
}

pub(super) trait Mutation: OwnerAction + Send + Sync {
    type Data: Send;

    fn execute(
        &self,
        s: &App,
        proof: Execution<'_>,
    ) -> impl Future<Output = Outcome<Self::Data>> + Send;

    fn respond(&self, result: sqlx::Result<Self::Data>) -> impl Future<Output = Response> + Send;

    async fn apply_confirmed(&self, s: &App, approval: &Approval) -> Response {
        let outcome = self.execute(s, Execution::Confirmed(approval)).await;
        self.respond(outcome.result).await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Submission {
    Direct,
    Options,
}

impl Submission {
    pub(super) async fn run<C: Mutation + StoredAction>(
        self,
        s: &App,
        prepared: (hmac::Tag, C),
    ) -> Response {
        self.run_with_pending(s, prepared, std::convert::identity)
            .await
    }

    /// Only `/options` with the SQL fresh-proof outcome may start confirmation.
    pub(super) async fn run_with_pending<C: Mutation, T: StoredAction>(
        self,
        s: &App,
        (tag, change): (hmac::Tag, C),
        into_pending: impl FnOnce(C) -> T,
    ) -> Response {
        let outcome = change.execute(s, Execution::Session(&tag)).await;
        if outcome.needs_confirmation(self) {
            return start(s, tag, into_pending(change)).await;
        }
        change.respond(outcome.result).await
    }
}

pub(super) async fn verify_mutation<T: Mutation + StoredAction>(
    State(s): State<App>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Response, VerifyError> {
    let (change, approval) = verify::<T>(&s, &id, req).await?;
    Ok(change.apply_confirmed(&s, &approval).await)
}

pub(super) fn receipt(operation_id: Uuid) -> Response {
    http::success(json!({"applied":true,"operation_id":operation_id}))
}

pub(super) enum MutationRejection {
    Missing,
    Error(StatusCode, &'static str, &'static str),
}

impl MutationRejection {
    pub(super) const fn conflict(code: &'static str, message: &'static str) -> Self {
        Self::Error(StatusCode::CONFLICT, code, message)
    }

    pub(super) fn response(self) -> Response {
        match self {
            Self::Missing => http::not_found_response(),
            Self::Error(status, code, message) => http::error(status, code, message),
        }
    }
}

pub(super) fn mutation_response(
    result: sqlx::Result<String>,
    operation_id: Uuid,
    invalid: fn() -> Response,
    rejection: impl FnOnce(&str) -> Option<MutationRejection>,
) -> Response {
    match result.as_deref() {
        Ok("applied") => receipt(operation_id),
        Ok("denied") => denied(),
        Ok("invalid") => invalid(),
        Ok(code) => rejection(code)
            .map(MutationRejection::response)
            .or_else(|| error(code))
            .unwrap_or_else(unavailable),
        Err(_) => unavailable(),
    }
}

pub(super) fn error(code: &str) -> Option<Response> {
    match code {
        FRESH_REQUIRED => Some(http::error(
            StatusCode::FORBIDDEN,
            "owner_confirmation_required",
            "Confirm this change before applying it.",
        )),
        "expired" => Some(expired()),
        "passkey_changed" => Some(http::error(
            StatusCode::CONFLICT,
            "owner_confirmation_expired",
            "Confirmation expired. Review the change again.",
        )),
        _ => None,
    }
}

pub(super) fn expired() -> Response {
    http::error(
        StatusCode::CONFLICT,
        "owner_confirmation_expired",
        "Confirmation expired or was already used.",
    )
}

pub(super) fn sign_in_required() -> Response {
    http::error(
        StatusCode::FORBIDDEN,
        "owner_recent_sign_in_required",
        "Sign in again with a passkey.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use serde_json::Value;

    #[test]
    fn only_options_with_the_fresh_proof_outcome_start_confirmation() {
        let fresh = Outcome::from(Ok("fresh_required".into()));
        assert!(fresh.needs_confirmation(Submission::Options));
        assert!(!fresh.needs_confirmation(Submission::Direct));
        for code in [
            "applied",
            "denied",
            "expired",
            "conflict",
            "passkey_changed",
        ] {
            assert!(
                !Outcome::from(Ok(code.into())).needs_confirmation(Submission::Options),
                "{code}"
            );
        }
        assert!(
            !Outcome::from(Err(sqlx::Error::RowNotFound)).needs_confirmation(Submission::Options)
        );
    }

    #[test]
    fn structured_outcomes_use_only_the_command_status_field() {
        let copy = Outcome::with_code(Ok(json!({"state":"fresh_required"})), |value| {
            value["state"].as_str()
        });
        assert!(copy.needs_confirmation(Submission::Options));
        assert!(!copy.needs_confirmation(Submission::Direct));

        let capture = |value: Option<Value>| {
            Outcome::with_code(Ok(value), |value| value.as_ref()?.get("error")?.as_str())
        };
        assert!(
            capture(Some(json!({"error":"fresh_required"})))
                .needs_confirmation(Submission::Options)
        );
        assert!(
            !capture(Some(json!({"state":"fresh_required"})))
                .needs_confirmation(Submission::Options)
        );
        assert!(!capture(None).needs_confirmation(Submission::Options));
    }

    #[tokio::test]
    async fn mutation_response_preserves_receipt_and_error_codes() {
        fn invalid() -> Response {
            http::error(StatusCode::BAD_REQUEST, "invalid_change", "Invalid change.")
        }

        let operation_id = Uuid::new_v4();
        let applied = mutation_response(Ok("applied".into()), operation_id, invalid, |_| {
            panic!("standard receipt does not consult the endpoint")
        });
        assert_eq!(applied.status(), StatusCode::OK);
        let body = to_bytes(applied.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["data"],
            json!({"applied":true,"operation_id":operation_id})
        );

        for (outcome, status, code) in [
            (Ok("denied"), StatusCode::UNAUTHORIZED, "admin_unauthorized"),
            (Ok("invalid"), StatusCode::BAD_REQUEST, "invalid_change"),
            (
                Ok("fresh_required"),
                StatusCode::FORBIDDEN,
                "owner_confirmation_required",
            ),
            (
                Ok("expired"),
                StatusCode::CONFLICT,
                "owner_confirmation_expired",
            ),
            (
                Ok("passkey_changed"),
                StatusCode::CONFLICT,
                "owner_confirmation_expired",
            ),
            (Ok("missing"), StatusCode::NOT_FOUND, "not_found"),
            (Ok("conflict"), StatusCode::CONFLICT, "resource_changed"),
            (
                Ok("unknown"),
                StatusCode::SERVICE_UNAVAILABLE,
                "admin_unavailable",
            ),
            (
                Err(sqlx::Error::RowNotFound),
                StatusCode::SERVICE_UNAVAILABLE,
                "admin_unavailable",
            ),
        ] {
            let response =
                mutation_response(outcome.map(str::to_owned), operation_id, invalid, |code| {
                    Some(match code {
                        "missing" => MutationRejection::Missing,
                        "conflict" => {
                            MutationRejection::conflict("resource_changed", "Review the resource.")
                        }
                        _ => return None,
                    })
                });
            assert_eq!(response.status(), status, "{code}");
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"]["code"].as_str(), Some(code));
        }
    }

    #[test]
    fn challenge_is_session_bound_once_only_and_expires() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[7; 32]);
        let session = hmac::sign(&key, b"owner-session");
        let other = hmac::sign(&key, b"another-session");
        let attempts = Attempts::default();
        let now = Instant::now();
        let context = || Context {
            tag: hmac::sign(&key, b"owner-session"),
            owner: Uuid::new_v4(),
            until: now + LIFE,
            deadline_ms: 100,
        };
        let id = attempts.issue(context(), "verify");
        assert!(attempts.take(id, &other, now).is_none());
        assert_eq!(attempts.take(id, &session, now).unwrap().1, "verify");
        assert!(attempts.take(id, &session, now).is_none());
        let expired = attempts.issue(context(), "verify");
        assert!(attempts.take(expired, &session, now + LIFE).is_none());
        for _ in 0..START_LIMIT {
            assert!(attempts.reserve(now));
        }
        assert!(!attempts.reserve(now + LIFE - Duration::from_millis(1)));
        assert!(attempts.reserve(now + LIFE));
    }

    #[test]
    fn rejected_codes_keep_the_same_challenge_until_the_budget_is_spent() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[7; 32]);
        let session = hmac::sign(&key, b"owner-session");
        let other = hmac::sign(&key, b"another-session");
        let attempts = CodeAttempts::default();
        let now = Instant::now();
        let owner = Uuid::new_v4();
        let id = attempts.issue_code(Context::session(session, owner, 100, now), "verify");

        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::BAD_REQUEST,
            StatusCode::BAD_REQUEST,
            StatusCode::BAD_REQUEST,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            assert!(attempts.take(id, &other, now).is_none());
            let (ctx, attempt) = attempts.take(id, &session, now).unwrap();
            assert_eq!(
                (ctx.owner, ctx.deadline_ms, ctx.until),
                (owner, 100, now + LIFE)
            );
            assert_eq!(attempt.state, "verify");
            assert_eq!(attempts.reject_code(id, ctx, attempt).status(), status);
        }
        assert!(attempts.take(id, &session, now).is_none());
    }
}
