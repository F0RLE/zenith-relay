use super::*;
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

struct Host {
    mutation: Mutex<()>,
    snapshot: Mutex<Option<PendingSnapshot>>,
    secrets: Mutex<HashMap<String, String>>,
    events: Mutex<Vec<OAuthFlowEvent>>,
    fail_write: Mutex<bool>,
    fail_delete: Mutex<bool>,
}

impl Host {
    fn new() -> Self {
        let snapshot = new_attempt(
            &CodexOAuthClient::new().unwrap(),
            "synthetic-login".into(),
            1455,
            10_000,
            None,
            None,
            None,
        )
        .unwrap();
        Self {
            mutation: Mutex::new(()),
            snapshot: Mutex::new(Some(snapshot)),
            secrets: Mutex::new(HashMap::new()),
            events: Mutex::new(Vec::new()),
            fail_write: Mutex::new(false),
            fail_delete: Mutex::new(false),
        }
    }
    fn callback(&self) -> String {
        let snapshot = self.snapshot.lock().unwrap();
        let snapshot = snapshot.as_ref().unwrap();
        let url: url::Url = snapshot.authorization_url.parse().unwrap();
        let state = url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1
            .into_owned();
        let mut callback: url::Url = snapshot.pending.redirect_uri().parse().unwrap();
        callback
            .query_pairs_mut()
            .append_pair("state", &state)
            .append_pair("code", "synthetic-code");
        callback.into()
    }
}

fn storage_error() -> OAuthFlowError {
    OAuthFlowError::new(OAuthFlowErrorCode::SnapshotIo, "synthetic storage failure")
}

#[test]
fn device_checkpoint_is_private_verified_and_single_use() {
    let host = Host::new();
    let id = "synthetic-login";
    let mut snapshot = host.read(id).unwrap();
    snapshot.pending = OAuthPendingSession::device(10_000);
    host.write(&snapshot).unwrap();
    *host.fail_write.lock().unwrap() = true;
    assert!(store_device_checkpoint(&host, id, "synthetic", 10_001).is_err());
    assert!(host.secrets.lock().unwrap().is_empty());
    assert!(host.events.lock().unwrap().is_empty());
    assert_eq!(host.read(id).unwrap().status, OAuthFlowStatus::Pending);
    *host.fail_write.lock().unwrap() = false;
    store_device_checkpoint(&host, id, "synthetic", 10_002).unwrap();
    assert!(store_device_checkpoint(&host, id, "late", 10_003).is_err());
    assert_eq!(
        host.load_secret(&snapshot.callback_secret_ref)
            .unwrap()
            .as_deref(),
        Some("synthetic")
    );
    assert_eq!(host.events.lock().unwrap().len(), 1);
    finish(&host, id, OAuthFlowStatus::Canceled).unwrap();
    assert!(host.secrets.lock().unwrap().is_empty());
    assert!(store_device_checkpoint(&host, id, "late", 10_004).is_err());
}

#[test]
fn device_flow_rejects_callbacks_and_needs_one_unexpired_claim() {
    let host = Host::new();
    let id = "synthetic-login";
    let url = host.callback();
    assert!(claim_device_completion(&host, id, 10_001).is_err());
    let mut snapshot = host.read(id).unwrap();
    snapshot.pending = OAuthPendingSession::device(10_000);
    assert!(!reusable(
        &snapshot,
        OAuthClientKind::Codex,
        None,
        None,
        10_001
    ));
    host.write(&snapshot).unwrap();
    assert!(accept_callback(&host, id, &url, 10_001).is_err());
    assert!(claim_device_completion(&host, id, snapshot.pending.expires_at_ms()).is_err());
    claim_device_completion(&host, id, 10_002).unwrap();
    assert!(claim_device_completion(&host, id, 10_003).is_err());
    assert!(exchange_material(&host, id, 10_003).is_err());
    store_exchange_checkpoint(&host, id, "completion", 10_004).unwrap();
    finish(&host, id, OAuthFlowStatus::Canceled).unwrap();
    assert!(store_exchange_checkpoint(&host, id, "late", 10_005).is_err());
    assert!(host.secrets.lock().unwrap().is_empty());
}

impl AttemptHost for Host {
    type Guard<'a> = MutexGuard<'a, ()>;
    fn lock(&self) -> Self::Guard<'_> {
        self.mutation.lock().unwrap()
    }
    fn read(&self, _: &str) -> Result<PendingSnapshot, OAuthFlowError> {
        self.snapshot
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(storage_error)
    }
    fn write(&self, snapshot: &PendingSnapshot) -> Result<(), OAuthFlowError> {
        if *self.fail_write.lock().unwrap() {
            return Err(storage_error());
        }
        *self.snapshot.lock().unwrap() = Some(snapshot.clone());
        Ok(())
    }
    fn remove(&self, _: &str) -> Result<(), OAuthFlowError> {
        *self.snapshot.lock().unwrap() = None;
        Ok(())
    }
    fn load_secret(&self, key: &str) -> Result<Option<String>, OAuthFlowError> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }
    fn save_secret(&self, key: &str, value: &str) -> Result<(), OAuthFlowError> {
        self.secrets
            .lock()
            .unwrap()
            .insert(key.into(), value.into());
        Ok(())
    }
    fn delete_secret(&self, key: &str) -> Result<(), OAuthFlowError> {
        if *self.fail_delete.lock().unwrap() {
            return Err(storage_error());
        }
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
    fn emit(&self, event: OAuthFlowEvent) {
        self.events.lock().unwrap().push(event);
    }
}

#[test]
fn callback_and_code_exchange_are_consumed_once() {
    let host = Host::new();
    let callback = host.callback();
    accept_callback(&host, "synthetic-login", &callback, 11_000).unwrap();
    assert_eq!(
        accept_callback(&host, "synthetic-login", &callback, 11_000)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::CallbackAlreadyReceived
    );
    exchange_material(&host, "synthetic-login", 11_000).unwrap();
    assert_eq!(
        exchange_material(&host, "synthetic-login", 11_000)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::RecoveryRequired
    );
    store_exchange_checkpoint(&host, "synthetic-login", "synthetic-checkpoint", 12_000).unwrap();
}

#[test]
fn denial_finishes_a_codex_attempt_only_with_the_matching_state() {
    let host = Host::new();
    let id = "synthetic-login";
    let mut denied = url::Url::parse(&host.callback()).unwrap();
    let state = denied
        .query_pairs()
        .find(|(key, _)| key == "state")
        .unwrap()
        .1
        .into_owned();
    denied.set_query(Some("state=wrong&error=access_denied"));
    assert_eq!(
        accept_callback(&host, id, denied.as_str(), 11_000)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::CallbackInvalid
    );
    assert_eq!(host.read(id).unwrap().status, OAuthFlowStatus::Pending);
    denied
        .query_pairs_mut()
        .clear()
        .append_pair("state", &state)
        .append_pair("error", "access_denied");
    assert_eq!(
        accept_callback(&host, id, denied.as_str(), 11_000)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::AuthorizationDenied
    );
    assert_eq!(host.read(id).unwrap().status, OAuthFlowStatus::Failed);
    assert!(host.secrets.lock().unwrap().is_empty());
    assert!(exchange_material(&host, id, 11_000).is_err());
}

#[test]
fn only_an_accepted_window_callback_can_save_its_proxy_hint() {
    let host = Host::new();
    let login_id = "synthetic-login";
    let hint = Some(AccountProxyHint::LastSignIn {
        country_code: Some("DE".into()),
    });
    assert!(
        accept_callback_with_proxy_hint(&host, login_id, "not a callback", 11_000, hint.clone())
            .is_err()
    );
    assert!(host.read(login_id).unwrap().callback_proxy_hint.is_none());

    let callback = host.callback();
    accept_callback_with_proxy_hint(&host, login_id, &callback, 11_000, hint.clone()).unwrap();
    assert!(accept_callback(&host, login_id, &callback, 11_000).is_err());
    assert_eq!(host.read(login_id).unwrap().callback_proxy_hint, hint);

    let loopback = Host::new();
    accept_callback(&loopback, login_id, &loopback.callback(), 11_000).unwrap();
    assert!(
        loopback
            .read(login_id)
            .unwrap()
            .callback_proxy_hint
            .is_none()
    );
}

#[test]
fn cancellation_fences_late_token_reply_and_diagnostics() {
    let host = Host::new();
    accept_callback(&host, "synthetic-login", &host.callback(), 11_000).unwrap();
    exchange_material(&host, "synthetic-login", 11_000).unwrap();
    finish(&host, "synthetic-login", OAuthFlowStatus::Canceled).unwrap();
    assert!(store_exchange_checkpoint(&host, "synthetic-login", "late-result", 12_000).is_err());
    report_diagnostic(
        &host,
        "synthetic-login",
        OAuthFlowProgress::new().diagnostic(None),
        12_000,
    );
    assert!(host.secrets.lock().unwrap().is_empty());
    assert_eq!(host.events.lock().unwrap().len(), 2);
}

#[test]
fn expired_attempt_cannot_accept_callback_or_exchange() {
    let host = Host::new();
    let expiry = host
        .snapshot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .pending
        .expires_at_ms();
    assert_eq!(
        accept_callback(&host, "synthetic-login", &host.callback(), expiry)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::Expired
    );
    accept_callback(&host, "synthetic-login", &host.callback(), 11_000).unwrap();
    assert_eq!(
        exchange_material(&host, "synthetic-login", expiry)
            .unwrap_err()
            .code,
        OAuthFlowErrorCode::Expired
    );
}

#[test]
fn failed_callback_commit_removes_uncommitted_secret() {
    let host = Host::new();
    *host.fail_write.lock().unwrap() = true;
    assert!(accept_callback(&host, "synthetic-login", &host.callback(), 11_000).is_err());
    assert!(host.secrets.lock().unwrap().is_empty());
    assert!(host.events.lock().unwrap().is_empty());
    assert_eq!(
        host.snapshot.lock().unwrap().as_ref().unwrap().status,
        OAuthFlowStatus::Pending
    );
}

#[test]
fn failed_exchange_claim_does_not_release_code() {
    let host = Host::new();
    accept_callback(&host, "synthetic-login", &host.callback(), 11_000).unwrap();
    *host.fail_write.lock().unwrap() = true;
    assert!(exchange_material(&host, "synthetic-login", 11_000).is_err());
    assert!(
        !host
            .snapshot
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .exchange_started
    );
}

#[test]
fn failed_cleanup_retains_recovery_record_and_does_not_emit_completion() {
    let host = Host::new();
    *host.fail_delete.lock().unwrap() = true;
    assert!(finish(&host, "synthetic-login", OAuthFlowStatus::Completed).is_err());
    assert!(host.snapshot.lock().unwrap().is_some());
    assert!(host.events.lock().unwrap().is_empty());
}
