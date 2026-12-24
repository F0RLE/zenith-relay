use super::*;
use std::{collections::VecDeque, sync::Mutex};

const AVAILABLE_BALANCE: &[u8] = br#"{"availableCount":1}"#;

struct State {
    replies: VecDeque<Result<StatusCode, &'static str>>,
    balances: VecDeque<(StatusCode, &'static [u8])>,
    balance_reads: Vec<usize>,
    requests: Vec<String>,
    recoveries: usize,
    marker: bool,
    current: bool,
    invalidate_on_reply: bool,
    record_fails: bool,
    allowed: VecDeque<bool>,
}

struct Host(Mutex<State>);

impl Host {
    fn new(replies: &[Result<StatusCode, &'static str>]) -> Self {
        Self(Mutex::new(State {
            replies: replies.iter().copied().collect(),
            balances: VecDeque::new(),
            balance_reads: Vec::new(),
            requests: Vec::new(),
            recoveries: 0,
            marker: false,
            current: true,
            invalidate_on_reply: false,
            record_fails: false,
            allowed: VecDeque::new(),
        }))
    }
}

impl ResetHost for Host {
    type Authorization = usize;
    type Error = &'static str;

    fn validate(&self) -> Result<(), Self::Error> {
        if self.0.lock().unwrap().current {
            Ok(())
        } else {
            Err("stale")
        }
    }

    fn error(error: ResetCreditsError) -> Self::Error {
        error.message
    }

    async fn prepare(&self) -> Result<usize, Self::Error> {
        Ok(0)
    }

    async fn recover(&self, rejected: &usize) -> Result<usize, Self::Error> {
        self.0.lock().unwrap().recoveries += 1;
        Ok(rejected + 1)
    }

    async fn balance(&self, authorization: &usize) -> Result<ResetHttpResponse, Self::Error> {
        let mut state = self.0.lock().unwrap();
        state.balance_reads.push(*authorization);
        let (status, body) = state
            .balances
            .pop_front()
            .unwrap_or((StatusCode::OK, AVAILABLE_BALANCE));
        Ok(ResetHttpResponse {
            status,
            response_body: body.to_vec(),
        })
    }

    fn clear_rejected(&self) -> Result<(), Self::Error> {
        self.validate()?;
        self.0.lock().unwrap().marker = false;
        Ok(())
    }

    async fn dispatch(
        &self,
        _: &usize,
        request_id: &str,
        _: Option<u64>,
    ) -> Result<Option<ResetHttpResponse>, Self::Error> {
        self.validate()?;
        let mut state = self.0.lock().unwrap();
        if state.record_fails {
            return Err("persist");
        }
        if !state.allowed.pop_front().unwrap_or(true) {
            return Ok(None);
        }
        state.marker = true;
        state.requests.push(request_id.to_owned());
        if state.invalidate_on_reply {
            state.current = false;
        }
        Ok(Some(ResetHttpResponse {
            status: state.replies.pop_front().expect("unexpected replay")?,
            response_body: Vec::new(),
        }))
    }
}

#[tokio::test]
async fn authorization_retry_reuses_dispatch_identity() {
    let host = Host::new(&[Ok(StatusCode::UNAUTHORIZED), Ok(StatusCode::OK)]);
    assert!(redeem(&host, "synthetic-redemption").await.unwrap());
    let state = host.0.lock().unwrap();
    assert_eq!(
        state.requests,
        ["synthetic-redemption", "synthetic-redemption"]
    );
    assert_eq!(state.balance_reads, [0, 1]);
    assert_eq!(state.recoveries, 1);
    assert!(state.marker);
}

#[tokio::test]
async fn authorization_retry_requires_fresh_confirmed_credits() {
    for (balance, message) in [
        (
            (StatusCode::OK, br#"{"availableCount":0}"#.as_slice()),
            "no reset credits are currently available for this account",
        ),
        (
            (StatusCode::OK, br#"{"credits":[{}]}"#.as_slice()),
            "reset credit availability is not confirmed for this account",
        ),
        (
            (StatusCode::UNAUTHORIZED, b"".as_slice()),
            "ChatGPT authorization expired. Sign in to this account again.",
        ),
    ] {
        let host = Host::new(&[Ok(StatusCode::UNAUTHORIZED), Ok(StatusCode::OK)]);
        host.0
            .lock()
            .unwrap()
            .balances
            .extend([(StatusCode::OK, AVAILABLE_BALANCE), balance]);
        assert_eq!(redeem(&host, "synthetic-redemption").await, Err(message));
        let state = host.0.lock().unwrap();
        assert_eq!(state.balance_reads, [0, 1]);
        assert_eq!(state.requests, ["synthetic-redemption"]);
        assert_eq!(state.recoveries, 1);
        assert!(!state.marker);
    }
}

#[tokio::test]
async fn ambiguous_response_or_transport_failure_is_never_replayed() {
    for reply in [
        Err("transport"),
        Ok(StatusCode::REQUEST_TIMEOUT),
        Ok(StatusCode::CONFLICT),
        Ok(StatusCode::TOO_EARLY),
        Ok(StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let host = Host::new(&[reply]);
        assert!(redeem(&host, "synthetic-redemption").await.is_err());
        let state = host.0.lock().unwrap();
        assert_eq!(state.requests.len(), 1);
        assert_eq!(state.balance_reads, [0]);
        assert_eq!(state.recoveries, 0);
        assert!(state.marker);
    }
}

#[tokio::test]
async fn failed_durable_write_prevents_provider_dispatch() {
    let host = Host::new(&[]);
    host.0.lock().unwrap().record_fails = true;
    assert_eq!(redeem(&host, "synthetic-redemption").await, Err("persist"));
    assert!(host.0.lock().unwrap().requests.is_empty());
}

#[tokio::test]
async fn replacement_during_request_prevents_old_completion_and_marker_cleanup() {
    let host = Host::new(&[Ok(StatusCode::UNAUTHORIZED)]);
    host.0.lock().unwrap().invalidate_on_reply = true;
    assert_eq!(redeem(&host, "synthetic-redemption").await, Err("stale"));
    let state = host.0.lock().unwrap();
    assert_eq!(state.recoveries, 0);
    assert!(state.marker);
}

#[tokio::test]
async fn policy_change_after_recovery_prevents_second_dispatch() {
    let host = Host::new(&[Ok(StatusCode::UNAUTHORIZED)]);
    host.0.lock().unwrap().allowed.extend([true, false]);
    assert!(!redeem(&host, "synthetic-redemption").await.unwrap());
    let state = host.0.lock().unwrap();
    assert_eq!(state.requests.len(), 1);
    assert!(!state.marker);
}

#[tokio::test]
async fn second_authorization_rejection_is_terminal() {
    let host = Host::new(&[Ok(StatusCode::UNAUTHORIZED), Ok(StatusCode::UNAUTHORIZED)]);
    assert!(redeem(&host, "synthetic-redemption").await.is_err());
    let state = host.0.lock().unwrap();
    assert_eq!(state.recoveries, 1);
    assert_eq!(state.requests.len(), 2);
    assert!(!state.marker);
}

#[tokio::test]
async fn balance_recovery_is_bounded_and_precedes_redemption() {
    let host = Host::new(&[]);
    host.0
        .lock()
        .unwrap()
        .balances
        .extend([(StatusCode::UNAUTHORIZED, AVAILABLE_BALANCE); 2]);
    assert!(redeem(&host, "synthetic-redemption").await.is_err());
    let state = host.0.lock().unwrap();
    assert_eq!(state.recoveries, 1);
    assert!(state.requests.is_empty());
    assert!(!state.marker);
}

#[tokio::test]
async fn malformed_inventory_does_not_record_or_send_a_redemption() {
    for body in [
        br#"{"credits":[{}]}"#.as_slice(),
        br#"{"credits":[null]}"#,
        br#"{"credits":[{"id":"fixture"}]}"#,
        br#"{"credits":[{"status":"available"},{}]}"#,
        br#"{"credits":[{"status":"available","expires_at":[]}]}"#,
        br#"{"availableCount":1,"credits":[{"status":"available","expires_at":"unknown"}]}"#,
        br#"{"credits":[{"status":"available","state":"used"}]}"#,
        br#"{"available_count":1,"availableCount":0}"#,
        br#"{"available_count":1,"data":{"availableCount":0}}"#,
        br#"{"available_count":1,"availableCount":[]}"#,
    ] {
        let host = Host::new(&[Ok(StatusCode::OK)]);
        host.0
            .lock()
            .unwrap()
            .balances
            .push_back((StatusCode::OK, body));
        let result = redeem(&host, "synthetic-redemption").await;
        let state = host.0.lock().unwrap();
        assert!(state.requests.is_empty(), "body: {body:?}");
        assert!(!state.marker, "body: {body:?}");
        assert_eq!(
            result,
            Err("reset credit availability is not confirmed for this account"),
            "body: {body:?}",
        );
    }
}
