use super::RequestIds;
use uuid::Uuid;

/// PostgreSQL returns nullable columns for refusals. Decode by name, and
/// never hand a partial grant (or a duplicate's request ID) to dispatch.
#[derive(sqlx::FromRow)]
pub(super) struct ReservationRow {
    result: String,
    rid: Option<Uuid>,
    attempt: Option<Uuid>,
    space: Option<Uuid>,
    epoch: Option<i64>,
    held: Option<i64>,
    offer: Option<Uuid>,
    tariff: Option<i64>,
    upstream_name: Option<String>,
}

pub(in crate::inference) struct Reservation {
    pub ids: RequestIds,
    pub space: Uuid,
    pub epoch: i64,
    pub held: i64,
    pub tariff: i64,
    pub upstream_cache: Option<String>,
}

pub(in crate::inference) enum Repeat {
    InProgress(Option<Uuid>),
    Finished(Option<Uuid>),
    Conflict,
    Unavailable,
}

impl Repeat {
    pub(super) fn decode(result: &str, id: Option<Uuid>) -> Self {
        match result {
            "in_progress" => Self::InProgress(id),
            "finished" => Self::Finished(id),
            "conflict" => Self::Conflict,
            _ => Self::Unavailable,
        }
    }
}

pub(in crate::inference) enum ReservationOutcome {
    New(Reservation),
    Repeat(Repeat),
    Denied,
    Unoffered,
    Continuation,
    GeminiContinuation,
    ThreadNotFound,
    ThreadUnsupportedRequest,
    ThreadFingerprintMismatch,
    ThreadContinueInFlight,
    ThreadAlreadyContinued,
    CacheUnavailable,
    WebsocketUnavailable,
    InsufficientFunds,
    FundsHeld,
    Capacity,
    Unavailable,
}

impl ReservationRow {
    fn grant(self) -> Option<Reservation> {
        Some(Reservation {
            ids: RequestIds {
                offer: self.offer?,
                request: self.rid?,
                attempt: self.attempt?,
            },
            space: self.space?,
            epoch: self.epoch?,
            held: self.held?,
            tariff: self.tariff?,
            upstream_cache: self.upstream_name,
        })
    }

    pub(super) fn decode(self) -> ReservationOutcome {
        use ReservationOutcome as R;
        match self.result.as_str() {
            "new" => self.grant().map_or(R::Unavailable, R::New),
            "denied" => R::Denied,
            "unoffered" => R::Unoffered,
            "continuation" => R::Continuation,
            "gemini_continuation" => R::GeminiContinuation,
            "thread_not_found" => R::ThreadNotFound,
            "thread_unsupported_request" => R::ThreadUnsupportedRequest,
            "thread_fingerprint_mismatch" => R::ThreadFingerprintMismatch,
            "thread_continue_in_flight" => R::ThreadContinueInFlight,
            "thread_already_continued" => R::ThreadAlreadyContinued,
            "cache_unavailable" => R::CacheUnavailable,
            "websocket_unavailable" => R::WebsocketUnavailable,
            "funds" => R::InsufficientFunds,
            "funds_held" => R::FundsHeld,
            "capacity" => R::Capacity,
            other => match Repeat::decode(other, self.rid) {
                Repeat::Unavailable => R::Unavailable,
                repeat => R::Repeat(repeat),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(result: &str) -> ReservationRow {
        ReservationRow {
            result: result.into(),
            rid: Some(Uuid::from_u128(1)),
            attempt: Some(Uuid::from_u128(2)),
            space: Some(Uuid::from_u128(3)),
            epoch: Some(4),
            held: Some(5),
            offer: Some(Uuid::from_u128(6)),
            tariff: Some(7),
            upstream_name: Some("cache".into()),
        }
    }

    #[test]
    fn only_complete_new_grants_authorize_dispatch() {
        use ReservationOutcome as R;
        let R::New(grant) = row("new").decode() else {
            panic!("complete reservation refused");
        };
        assert_eq!(grant.ids.request.as_u128(), 1);
        assert_eq!(grant.ids.attempt.as_u128(), 2);
        assert_eq!(grant.space.as_u128(), 3);
        assert_eq!((grant.epoch, grant.held, grant.tariff), (4, 5, 7));
        assert_eq!(grant.ids.offer.as_u128(), 6);
        assert_eq!(grant.upstream_cache.as_deref(), Some("cache"));
        let mut incomplete = row("new");
        incomplete.attempt = None;
        assert!(matches!(incomplete.decode(), R::Unavailable));
        assert!(matches!(row("unexpected").decode(), R::Unavailable));
        assert!(matches!(row("funds").decode(), R::InsufficientFunds));
        assert!(matches!(row("funds_held").decode(), R::FundsHeld));
        assert!(matches!(
            row("finished").decode(),
            R::Repeat(Repeat::Finished(Some(id))) if id == grant.ids.request
        ));
    }
}
