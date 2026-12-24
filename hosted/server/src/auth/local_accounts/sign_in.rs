use super::super::desktop_auth::{self, Binding};
use super::{
    App, Workspace, account_routes, authorize, busy, http, invalid, matches_session, not_found,
    now_ms, projection, storage_error,
    store::{Account, Credential, MAX_ACCOUNTS, Store, fixed_client_identity},
};
use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use ring::hmac;
use serde::Deserialize;
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;
use zenith_relay_core::{
    accounts::linked_quota::{shares_quota, uses_linked_quota},
    poison::mutex as lock,
    providers::chatgpt::{
        OAuthClientKind, SiwcRegistration,
        connector::{
            oauth::{CodexOAuthClient, OAuthTokenSet},
            oauth_flow::{
                self as flow, AttemptHost, OAuthFlowError as FlowError, OAuthFlowErrorCode,
                OAuthFlowEvent, OAuthFlowStatus as Status, PendingSnapshot,
            },
        },
    },
    providers::connectors::{
        AccountConnector, AccountMethod, AccountSignInFlow, AuthAttempt, AuthCapabilities,
        AuthDecision, AuthPurpose, AuthTarget,
    },
};
use zeroize::Zeroizing;

pub(super) fn advertise(
    view: &mut serde_json::Value,
    server: bool,
    auth: zenith_relay_core::providers::access::AuthSwitches,
) {
    let mut connectors = auth.account_connectors();
    // Preserve the installation's preferred first choice, not a second registry.
    if server {
        connectors.sort_by_key(|entry| entry.id != OAuthClientKind::Siwc.connector_id());
    }
    let legacy: Vec<_> = connectors
        .iter()
        .filter_map(|entry| entry.chatgpt_client())
        .collect();
    view["sign_in_methods"] = serde_json::json!(legacy);
    view["account_connectors"] = serde_json::json!(connectors);
}

pub(super) fn quota_catalog(
    auth: zenith_relay_core::providers::access::AuthSwitches,
) -> Vec<OAuthClientKind> {
    auth.account_connectors()
        .iter()
        .filter_map(|entry| entry.chatgpt_client())
        .collect()
}

/// A missing observation or a transient read error must not replace a saved grant.
pub(super) fn quota_methods<'a>(
    catalog: &[OAuthClientKind],
    owner: &Account,
    routes: impl Iterator<Item = &'a Account>,
    now: u64,
) -> Vec<AccountMethod> {
    if !uses_linked_quota(owner.method)
        || !catalog.contains(&owner.method)
        || owner.state(now) != "connected"
        || owner
            .operating
            .quota
            .standard_windows()
            .any(|window| window.available_basis_points.is_some())
    {
        return Vec::new();
    }
    let mut methods: Vec<_> = catalog
        .iter()
        .copied()
        .filter(|&method| shares_quota(method))
        .map(AccountMethod::from)
        .collect();
    for row in routes.filter(|row| row.id != owner.id && shares_quota(row.method)) {
        if !row.operating.enabled || row.operating.member_rules.draining || row.trash.is_some() {
            methods.retain(|method| *method != AccountMethod::from(row.method));
        } else if catalog.contains(&row.method) && !row.needs_sign_in(now) {
            return Vec::new();
        }
    }
    methods
}

pub(super) struct Attempt {
    id: Uuid,
    owner: hmac::Tag,
    expires_ms: u64,
    scope: Scope,
    client: CodexOAuthClient,
    mutation: Mutex<()>,
    data: Mutex<AttemptData>,
}

#[derive(Default)]
struct Scope {
    binding: Binding,
    removal_epoch: u64,
    target: Option<(Uuid, Uuid)>,
    link_to: Option<LinkTarget>,
    // The destination of a fresh card login is not known until the issuer
    // returns its identity. Never replace a grant created/edited meanwhile.
    candidates: Vec<(Uuid, Uuid, Uuid)>,
}

impl Scope {
    fn card(&self) -> Option<Uuid> {
        self.link_to
            .map(|link| link.id)
            .or_else(|| self.target.map(|(id, _)| id))
    }

    fn permits_destination(&self, store: &Store, grant: &SignedIn) -> bool {
        if self.link_to.is_none() || self.target.is_some() {
            return true;
        }
        store
            .accounts
            .iter()
            .filter(|row| row.method == grant.method && row.identity == grant.identity)
            .all(|row| {
                self.candidates
                    .contains(&(row.id, row.operating.revision, row.operating.binding))
            })
    }

    fn purpose(&self) -> AuthPurpose {
        match self.link_to {
            Some(link) if link.quota_only => AuthPurpose::ReadQuota,
            Some(_) => AuthPurpose::Attach,
            None if self.target.is_some() => AuthPurpose::Reauthenticate,
            None => AuthPurpose::Connect,
        }
    }

    fn current(&self, store: &Store) -> bool {
        let current = |(id, revision)| {
            store
                .active_account(id)
                .is_some_and(|row| row.operating.revision == revision)
        };
        store.removal_epoch == self.removal_epoch
            && self.target.is_none_or(current)
            && self
                .link_to
                .is_none_or(|link| current((link.id, link.revision)) && store.is_selected(link.id))
    }
}

struct AttemptData {
    snapshot: Option<PendingSnapshot>,
    secret: Option<Zeroizing<String>>,
    terminal: Option<(Status, Option<Uuid>)>,
    stop: Option<oneshot::Sender<()>>,
}

impl Attempt {
    fn new(
        owner: hmac::Tag,
        id: Uuid,
        snapshot: PendingSnapshot,
        client: CodexOAuthClient,
        stop: oneshot::Sender<()>,
        scope: Scope,
    ) -> Self {
        Self {
            id,
            owner,
            expires_ms: snapshot.pending.expires_at_ms(),
            scope,
            client,
            mutation: Mutex::default(),
            data: Mutex::new(AttemptData {
                snapshot: Some(snapshot),
                secret: None,
                terminal: None,
                stop: Some(stop),
            }),
        }
    }

    fn result(&self) -> (Status, Option<Uuid>) {
        let data = lock(&self.data);
        data.terminal.unwrap_or_else(|| {
            let status = data
                .snapshot
                .as_ref()
                .map_or(Status::Pending, |snapshot| snapshot.status)
                .at(self.expires_ms, now_ms());
            (status, None)
        })
    }

    fn status(&self) -> Status {
        self.result().0
    }

    fn active(&self) -> bool {
        self.status().active()
    }

    fn permits(&self, store: &Store, snapshot: &PendingSnapshot) -> bool {
        let kind = self.client.kind();
        let view = AuthAttempt {
            id: &snapshot.login_id,
            connector: kind.connector_id(),
            category: AuthTarget::Account,
            purpose: self.scope.purpose(),
            source: self.scope.link_to.map(|link| (link.id, link.revision)),
            target: self.scope.target,
            expires_at_ms: self.expires_ms,
            state: snapshot.status,
        };
        snapshot.pending.client_kind() == kind
            && snapshot.login_id == self.id.to_string()
            && store.auth.account(kind)
            && self.scope.removal_epoch == store.removal_epoch
            && self
                .scope
                .link_to
                .is_none_or(|link| store.is_selected(link.id))
            && view.check(now_ms(), |id, revision| {
                store
                    .active_account(*id)
                    .is_some_and(|row| row.operating.revision == *revision)
            }) == AuthDecision::Allowed
    }

    fn commit(&self, persist: impl FnOnce(&PendingSnapshot) -> Option<Uuid>) -> bool {
        let _guard = self.lock();
        let Ok(snapshot) = self.read(&self.id.to_string()) else {
            return false;
        };
        if snapshot.require_exchange_claim(now_ms()).is_err() {
            return false;
        }
        let account = persist(&snapshot);
        self.set_terminal(
            account.map_or((Status::Failed, None), |id| (Status::Completed, Some(id))),
        );
        account.is_some()
    }

    fn finish(&self, status: Status) {
        self.set_terminal((status, None));
    }

    fn set_terminal(&self, result: (Status, Option<Uuid>)) {
        let mut data = lock(&self.data);
        if data.terminal.is_some() {
            return;
        }
        data.snapshot = None;
        data.secret = None;
        data.terminal = Some(result);
        if let Some(stop) = data.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl AttemptHost for Attempt {
    type Guard<'a> = MutexGuard<'a, ()>;

    fn lock(&self) -> Self::Guard<'_> {
        lock(&self.mutation)
    }

    fn read(&self, login_id: &str) -> Result<PendingSnapshot, FlowError> {
        lock(&self.data)
            .snapshot
            .as_ref()
            .filter(|s| s.login_id == login_id)
            .cloned()
            .ok_or_else(|| {
                FlowError::new(
                    OAuthFlowErrorCode::InvalidLoginId,
                    "Sign-in attempt is no longer active",
                )
            })
    }

    fn write(&self, snapshot: &PendingSnapshot) -> Result<(), FlowError> {
        lock(&self.data).snapshot = Some(snapshot.clone());
        Ok(())
    }

    fn remove(&self, _: &str) -> Result<(), FlowError> {
        lock(&self.data).snapshot = None;
        Ok(())
    }

    fn load_secret(&self, _: &str) -> Result<Option<String>, FlowError> {
        Ok(lock(&self.data)
            .secret
            .as_ref()
            .map(|s| s.as_str().to_owned()))
    }

    fn save_secret(&self, _: &str, value: &str) -> Result<(), FlowError> {
        lock(&self.data).secret = Some(Zeroizing::new(value.to_owned()));
        Ok(())
    }

    fn delete_secret(&self, _: &str) -> Result<(), FlowError> {
        lock(&self.data).secret = None;
        Ok(())
    }

    fn emit(&self, event: OAuthFlowEvent) {
        if matches!(
            event.status,
            Status::Failed | Status::Expired | Status::Canceled | Status::Completed
        ) {
            self.finish(event.status);
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    #[serde(default, deserialize_with = "specified")]
    connector_id: Option<String>,
    #[serde(default, deserialize_with = "specified")]
    sign_in_flow: Option<AccountSignInFlow>,
    #[serde(default, deserialize_with = "specified")]
    method: Option<OAuthClientKind>,
    target: Option<Uuid>,
    target_revision: Option<Uuid>,
    link_to: Option<LinkTarget>,
}

// Only omission means a legacy request. A null or unknown connector must
// never start the default provider's flow.
fn specified<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

impl Start {
    fn issuer(&self) -> Option<OAuthClientKind> {
        let id = self
            .connector_id
            .as_deref()
            .unwrap_or_else(|| self.method.unwrap_or(OAuthClientKind::Siwc).connector_id());
        let (issuer, _) = zenith_relay_core::providers::chatgpt::connector::sign_in_method(
            id,
            self.sign_in_flow,
        )?;
        self.method
            .is_none_or(|method| method == issuer)
            .then_some(issuer)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkTarget {
    id: Uuid,
    revision: Uuid,
    #[serde(default)]
    quota_only: bool,
}

struct Callback {
    app: App,
    workspace: Arc<Workspace>,
    attempt: Arc<Attempt>,
    redirect: url::Url,
    host: String,
}

pub(super) fn label(value: &str) -> String {
    let text = value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>();
    if text.is_empty() {
        "ChatGPT".into()
    } else {
        text
    }
}

pub(super) async fn start(
    State(s): State<App>,
    axum::Extension(binding): axum::Extension<Binding>,
    headers: HeaderMap,
    http::JsonInput(input): http::JsonInput<Start>,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, true).await?;
    let method = input.issuer().ok_or_else(invalid)?;
    if binding.0.is_some() {
        let (issuer, flow) = zenith_relay_core::providers::chatgpt::connector::sign_in_method(
            input.connector_id.as_deref().ok_or_else(invalid)?,
            input.sign_in_flow,
        )
        .ok_or_else(invalid)?;
        if issuer != method
            || (flow != AccountSignInFlow::DeviceAuthorization
                && !AuthCapabilities::supports_private_flow(
                    method.connector_id(),
                    AuthTarget::Account,
                    flow,
                ))
            || input.target.is_some() != input.target_revision.is_some()
        {
            return Err(invalid().into());
        }
    }
    if input.target.is_some() && input.link_to.is_some() {
        return Err(invalid().into());
    }

    let (client, scope) = {
        let store = workspace.store.lock().map_err(|_| storage_error())?;
        if !store.auth.account(method) {
            return Err(invalid().into());
        }
        let mut account = match input.target {
            Some(id) => Some(
                store
                    .accounts
                    .iter()
                    .find(|a| a.id == id && a.method == method && a.trash.is_none())
                    .ok_or_else(not_found)?,
            ),
            None => None,
        };
        if input
            .target_revision
            .is_some_and(|revision| account.is_none_or(|row| row.operating.revision != revision))
        {
            return Err(super::pool::changed().into());
        }
        let anchor = if let Some(target) = input.link_to {
            let row = store.active_account(target.id).ok_or_else(not_found)?;
            if row.operating.revision != target.revision
                || row.method == method
                || !store.is_selected(row.id)
            {
                return Err(super::pool::changed().into());
            }
            if target.quota_only {
                account = quota_target(&store, row, method, now_ms())?;
            } else if account_routes::selection(&store, row, method)?.is_some() {
                return Err(super::pool::changed().into());
            }
            Some(row)
        } else {
            None
        };
        let proxy = account
            .or(anchor)
            .map(Account::proxy)
            .transpose()
            .map_err(|_| invalid())?
            .flatten();
        // The server's authenticated proxy is not an available Desktop window
        // route. Never start an unproxied WebView or export its credentials.
        if binding.0.is_some()
            && proxy.is_some()
            && input.sign_in_flow != Some(AccountSignInFlow::DeviceAuthorization)
        {
            return Err(http::error(
                StatusCode::CONFLICT,
                "private_route_unavailable",
                "The sign-in window cannot use the required connection route.",
            )
            .into());
        }
        let client = CodexOAuthClient::new_with_proxy_for_kind(method, proxy.as_ref())
            .map_err(|_| invalid())?;
        let client = if method == OAuthClientKind::Siwc {
            let registration = match account {
                Some(account) => Some(account.registration.as_ref().ok_or_else(not_found)?),
                None => None,
            };
            let host_id =
                scope_device_profile(&store, input.target.or(input.link_to.map(|link| link.id)))
                    .map_or_else(
                        || format!("urn:uuid:{}", Uuid::new_v4()),
                        |id| {
                            zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(&id)
                                .siwc_host_id()
                        },
                    );
            client
                .with_siwc_registration(host_id, registration)
                .map_err(|_| invalid())?
        } else {
            client
        };
        let scope = Scope {
            binding,
            removal_epoch: store.removal_epoch,
            target: account.map(|row| (row.id, row.operating.revision)),
            link_to: input.link_to,
            candidates: store
                .accounts
                .iter()
                .filter(|row| {
                    anchor.is_some()
                        && account.is_none()
                        && row.method == method
                        && row.trash.is_none()
                })
                .map(|row| (row.id, row.operating.revision, row.operating.binding))
                .collect(),
        };
        if !AuthCapabilities::registered(method.connector_id(), AuthTarget::Account)
            .allows(scope.purpose())
        {
            return Err(invalid().into());
        }
        (client, scope)
    };
    // A trusted pane may open only the attempt whose single-use challenge it
    // just approved. The middleware already took and verified that challenge.
    let id = if binding.0.is_some() {
        crate::auth::browser::one(&headers, "x-relay-challenge")
            .and_then(|raw| Uuid::parse_str(raw).ok())
            .ok_or_else(invalid)?
    } else {
        Uuid::new_v4()
    };
    begin_sign_in(&workspace, &owner, scope.card(), id)?;
    let target = scope.target.map(|(id, _)| id.to_string());
    if input.sign_in_flow == Some(AccountSignInFlow::DeviceAuthorization) {
        let (snapshot, login, challenge) =
            flow::new_device_attempt(&client, id.to_string(), target.as_deref(), None)
                .await
                .map_err(|_| storage_error())?;
        let (stop, stopped) = oneshot::channel();
        let attempt = Attempt::new(owner, id, snapshot, client, stop, scope);
        if !session_active(&s, &attempt).await {
            return Err(not_found().into());
        }
        let attempt = reserve_attempt(&workspace, attempt)?;
        let expires_in = Duration::from_millis(attempt.expires_ms.saturating_sub(now_ms()));
        let until_done = wait_for_finish(
            s.clone(),
            attempt.clone(),
            stopped,
            tokio::time::Instant::now() + expires_in,
        );
        tokio::spawn(async move {
            let response = tokio::select! {
                biased;
                _ = until_done => return,
                result = login.wait() => result,
            };
            if let Ok(tokens) = response
                && flow::claim_device_completion(attempt.as_ref(), &id.to_string(), now_ms())
                    .is_ok()
            {
                let _route = match attempt.scope.target {
                    Some((id, _)) => Some(workspace.pool.auth.host.lock_account(id).await),
                    None => None,
                };
                if commit_tokens(&s, &workspace, &attempt, tokens).await {
                    return;
                }
            }
            let _guard = attempt.lock();
            attempt.finish(if now_ms() >= attempt.expires_ms {
                Status::Expired
            } else {
                Status::Failed
            });
        });
        return Ok(http::success(serde_json::json!({
            "id": id,
            "connector_id": method.connector_id(),
            "sign_in_flow": AccountSignInFlow::DeviceAuthorization,
            "url": challenge.verification_uri,
            "user_code": challenge.user_code,
            "expires_at_ms": challenge.expires_at_ms,
            "poll_after_seconds": challenge.poll_after_seconds,
            "native_callback": false,
            "manual_callback": false,
        })));
    }
    let now = now_ms();
    let (snapshot, listener) =
        flow::new_browser_attempt(&client, id.to_string(), now, target.as_deref(), None, None)
            .await
            .map_err(|_| storage_error())?;
    let start = snapshot.start();
    let redirect = url::Url::parse(&start.redirect_uri).map_err(|_| invalid())?;
    let (stop, stopped) = oneshot::channel();
    let attempt = Attempt::new(owner, id, snapshot, client, stop, scope);
    if !session_active(&s, &attempt).await {
        return Err(not_found().into());
    }
    let attempt = reserve_attempt(&workspace, attempt)?;
    let expires_in = Duration::from_millis(start.expires_at_ms.saturating_sub(now_ms()));
    let deadline = tokio::time::Instant::now() + expires_in;
    let until_done = wait_for_finish(s.clone(), attempt.clone(), stopped, deadline);
    // On a remote installation the browser's loopback is not this machine.
    // Keep the original redirect and the same session-bound callback validator.
    let manual_callback =
        binding.0.is_none() && !super::local_origin(&s.origin) && listener.is_some();
    if let Some(listener) = listener.filter(|_| !manual_callback && binding.0.is_none()) {
        // Codex redirects to `localhost`; the TCP socket binds to 127.0.0.1.
        let host = redirect[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
        let router = Router::new()
            .route(flow::CALLBACK_PATH, get(receive))
            .with_state(Arc::new(Callback {
                app: s,
                workspace,
                attempt,
                redirect,
                host,
            }));
        tokio::spawn(async move {
            let server = axum::serve(listener, router).with_graceful_shutdown(until_done);
            // Bound abandoned HTTP connections even if graceful shutdown waits for a peer.
            let _ =
                tokio::time::timeout_at(deadline + Duration::from_secs(5), server.into_future())
                    .await;
        });
    } else {
        tokio::spawn(until_done);
    }
    Ok(http::success(serde_json::json!({
        "id": id,
        "connector_id": method.connector_id(),
        "url": start.authorization_url,
        "expires_at_ms": start.expires_at_ms,
        "native_callback": true,
        "manual_callback": manual_callback,
    })))
}

async fn wait_for_finish(
    app: App,
    attempt: Arc<Attempt>,
    stopped: oneshot::Receiver<()>,
    deadline: tokio::time::Instant,
) {
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if !session_active(&app, &attempt).await {
                break;
            }
        }
    };
    tokio::select! {
        _ = stopped => {},
        _ = watch => {
            let _guard = attempt.lock();
            attempt.finish(Status::Canceled);
        },
        _ = tokio::time::sleep_until(deadline) => {
            let _guard = attempt.lock();
            attempt.finish(Status::Expired);
        },
    }
}

fn begin_sign_in(
    workspace: &Workspace,
    owner: &hmac::Tag,
    card: Option<Uuid>,
    id: Uuid,
) -> http::ResponseResult<()> {
    let mut work = workspace.work.lock().map_err(|_| storage_error())?;
    let now = now_ms();
    work.attempts.retain(|a| a.expires_ms > now);
    work.latest_sign_in.retain(|_, (_, _, until)| *until > now);
    if work.attempts.len() + work.latest_sign_in.len() >= 24
        || work
            .latest_sign_in
            .get(&card)
            .is_some_and(|(_, session, _)| !matches_session(session, owner))
        || work
            .attempts
            .iter()
            .any(|a| a.scope.card() == card && a.active() && !matches_session(&a.owner, owner))
    {
        return Err(busy().into());
    }
    work.latest_sign_in
        .insert(card, (id, *owner, now.saturating_add(60_000)));
    Ok(())
}

fn reserve_attempt(workspace: &Workspace, attempt: Attempt) -> http::ResponseResult<Arc<Attempt>> {
    let mut work = workspace.work.lock().map_err(|_| storage_error())?;
    // A slow challenge must not supersede a newer sign-in from the same owner.
    let card = attempt.scope.card();
    let now = now_ms();
    if !work
        .latest_sign_in
        .get(&card)
        .is_some_and(|(id, owner, until)| {
            *id == attempt.id && matches_session(owner, &attempt.owner) && *until > now
        })
        || attempt.expires_ms <= now
    {
        return Err(busy().into());
    }
    work.latest_sign_in.remove(&card);
    for previous in work
        .attempts
        .iter()
        .filter(|previous| previous.scope.card() == card)
    {
        let _guard = previous.lock();
        if previous.active() {
            if !matches_session(&previous.owner, &attempt.owner) {
                return Err(busy().into());
            }
            // A fresh start must recover even if the old tab never received its attempt ID.
            previous.finish(Status::Canceled);
        }
    }
    let attempt = Arc::new(attempt);
    work.attempts.push(attempt.clone());
    Ok(attempt)
}

async fn session_active(app: &App, attempt: &Attempt) -> bool {
    app.auth
        .as_ref()
        .and_then(|admin| admin.local_accounts.as_ref())
        .is_some_and(|workspace| {
            workspace.store.lock().is_ok_and(|store| {
                store.auth.account(attempt.client.kind()) && attempt.scope.current(&store)
            })
        })
        && matches!(
            projection::read_mode(app, &attempt.owner).await,
            Ok(Some(_))
        )
        && attempt
            .scope
            .binding
            .lock(app, &attempt.owner)
            .await
            .is_ok()
}

struct SignedIn {
    completed: Instant,
    method: OAuthClientKind,
    identity: String,
    registration: Option<SiwcRegistration>,
    label: String,
    plan: Option<String>,
    credential: Credential,
}

impl SignedIn {
    fn from_tokens(method: OAuthClientKind, tokens: OAuthTokenSet) -> Option<Self> {
        let registration = tokens.siwc_registration().cloned();
        let claims = tokens.identity_claims().ok()??;
        let identity = match (method, &registration) {
            (OAuthClientKind::Siwc, Some(registration)) => registration.identity_key(),
            (OAuthClientKind::Siwc, None) | (_, Some(_)) => return None,
            (_, None) => fixed_client_identity(
                method,
                claims.account_id(),
                claims.user_id(),
                claims.email(),
            )?,
        };
        let (access, refresh, id, expires_ms) = tokens.into_secret_parts();
        Some(Self {
            completed: Instant::now(),
            method,
            identity,
            registration,
            label: label(claims.email().unwrap_or("ChatGPT")),
            plan: claims
                .plan_type()
                .map(str::trim)
                .filter(|p| !p.is_empty() && p.len() <= 64 && !p.chars().any(char::is_control))
                .map(str::to_owned),
            credential: Credential {
                access,
                refresh,
                id,
                expires_ms,
            },
        })
    }
}

fn scope_device_profile(store: &Store, account: Option<Uuid>) -> Option<String> {
    account.map(|id| store.device_profile_id(&id.to_string()).to_owned())
}

fn prepare_save(
    store: &Store,
    target: Option<Uuid>,
    grant: SignedIn,
    now: u64,
) -> Option<(Vec<Account>, Uuid)> {
    let SignedIn {
        completed: _,
        method,
        identity,
        mut registration,
        label,
        plan,
        credential,
    } = grant;
    let mut accounts = store.accounts.clone();
    let current = accounts.iter_mut().find(|account| {
        account.method == method
            && account.identity == identity
            && target.is_none_or(|id| account.id == id)
    });
    let id = if let Some(account) = current {
        if account.trash.is_some()
            || target.is_none()
                && (account.authorized_ms.is_some() || account.operating.proxy.is_some())
        {
            return None;
        }
        if let Some(registration) = registration.as_mut() {
            let previous = account.registration.as_ref()?;
            let account_host = zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
                &scope_device_profile(store, Some(account.id))?,
            )
            .siwc_host_id();
            // The exchange used the saved OAuth client and principal. Only the
            // local ownership binding changes; a foreign registration still
            // cannot silently attach itself to this account.
            if registration.host_id != previous.host_id && registration.host_id != account_host {
                return None;
            }
            registration.host_id = account_host;
        }
        account.registration = registration;
        account.credential = Some(credential);
        account.plan = plan;
        account.authorized_ms = Some(now);
        account.operating.invalidate_observations();
        account.operating.binding = Uuid::new_v4();
        account.operating.secret = None;
        account.operating.rotation = None;
        account.operating.auth = zenith_relay_core::accounts::AccountAuthState::Active;
        account.id
    } else {
        if target.is_some() || accounts.len() >= MAX_ACCOUNTS {
            return None;
        }
        let id = Uuid::new_v4();
        if let Some(registration) = registration.as_mut() {
            registration.host_id =
                zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(&id.to_string())
                    .siwc_host_id();
        }
        accounts.push(Account {
            id,
            identity,
            label,
            method,
            plan,
            registration,
            credential: Some(credential),
            note: String::new(),
            imported_proxy_endpoint: None,
            login_notes: Default::default(),
            created_ms: now,
            authorized_ms: Some(now),
            trash: None,
            operating: super::store::Operating {
                auth: zenith_relay_core::accounts::AccountAuthState::Active,
                ..Default::default()
            },
        });
        id
    };
    Some((accounts, id))
}

/// Resolve reauthentication on the server, never from an inactive ID supplied by the UI.
fn quota_target<'a>(
    store: &'a Store,
    anchor: &Account,
    method: OAuthClientKind,
    now: u64,
) -> http::ResponseResult<Option<&'a Account>> {
    let routes = || {
        store
            .route_ids(anchor.id)
            .filter_map(|id| store.active_account(id))
    };
    if !quota_methods(&quota_catalog(store.auth), anchor, routes(), now).contains(&method.into()) {
        return Err(super::pool::changed().into());
    }
    let saved = routes().find(|row| row.method == method);
    if saved.is_none() && account_routes::selection(store, anchor, method)?.is_some() {
        return Err(super::pool::changed().into());
    }
    Ok(saved)
}

fn prepare_link(
    store: &Store,
    anchor: LinkTarget,
    grant: SignedIn,
    now: u64,
) -> Option<(
    Vec<Account>,
    Uuid,
    zenith_relay_core::accounts::AccountRouteGroup,
)> {
    // Only a new targeted exchange can refresh a standalone reader. Do not
    // move another card's membership, merge its group or choose a duplicate.
    let mut matching = store
        .accounts
        .iter()
        .filter(|row| row.method == grant.method && row.identity == grant.identity);
    let target = matching.next();
    if matching.next().is_some()
        || target.is_some_and(|row| {
            row.trash.is_some()
                || row.operating.in_pool
                || !row.operating.enabled
                || row.operating.member_rules.draining
                || store.route_ids(row.id).any(|id| id != row.id)
                || row.authorized_ms.is_some()
                    && !matches!(
                        grant.method,
                        OAuthClientKind::ExcelBps | OAuthClientKind::Codex
                    )
        })
    {
        return None;
    }
    if store.active_account(anchor.id)?.operating.revision != anchor.revision
        || !store.is_selected(anchor.id)
    {
        return None;
    }
    let completed = grant.completed;
    let (mut accounts, id) = prepare_save(store, target.map(|row| row.id), grant, now)?;
    let group = account_routes::link_signed_in(
        store,
        &mut accounts,
        anchor.id,
        id,
        Some((anchor.revision, completed)),
    )?;
    if let Some(registration) = accounts
        .iter_mut()
        .find(|account| account.id == id)
        .and_then(|account| account.registration.as_mut())
    {
        registration.host_id = zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(
            &group.account_ids[0],
        )
        .siwc_host_id();
    }
    Some((accounts, id, group))
}

fn persist_signed_in(
    workspace: &Arc<Workspace>,
    store: &mut Store,
    target: Option<Uuid>,
    link: Option<LinkTarget>,
    grant: SignedIn,
    now: u64,
) -> Option<Uuid> {
    if !store.auth.account(grant.method) {
        return None;
    }
    if let Some(link) = link.filter(|link| link.quota_only) {
        let owner = store.active_account(link.id)?;
        let saved = quota_target(store, owner, grant.method, now).ok()?;
        if saved.map(|row| row.id) != target {
            return None;
        }
    }
    // A saved reader is reauthenticated in place. Only a new grant needs linking.
    let (accounts, id, link) = if let Some(link) = link.filter(|_| target.is_none()) {
        let (accounts, id, mut group) = prepare_link(store, link, grant, now)?;
        if link.quota_only {
            group.selected_account_id = link.id.to_string();
        }
        (accounts, id, Some((link.id, group)))
    } else {
        let (accounts, id) = prepare_save(store, target, grant, now)?;
        (accounts, id, None)
    };
    let prior = store.active_account(id).map(|row| row.operating.binding);
    if let Some((anchor, group)) = link {
        account_routes::commit(workspace, store, accounts, anchor, group).ok()?;
    } else {
        if let Some(routes) = account_routes::reconcile_first_sign_in(store, &accounts, id, now) {
            let mut accounts = accounts;
            let profile_id =
                zenith_relay_core::accounts::AccountRouteScope::resolve(&routes, &id.to_string())
                    .device_profile_id()
                    .to_owned();
            if let Some(registration) = accounts
                .iter_mut()
                .find(|account| account.id == id)
                .and_then(|account| account.registration.as_mut())
            {
                registration.host_id =
                    zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(&profile_id)
                        .siwc_host_id();
            }
            workspace
                .pool
                .commit_routes(store, accounts, &[id], routes)
                .ok()?;
        } else {
            workspace.pool.commit(store, accounts, &[id], false).ok()?;
        }
    }
    if let Some(binding) = prior {
        workspace.pool.auth.authority.remove(&binding.to_string());
    }
    super::pool::reconcile_refresh(workspace, store);
    Some(id)
}

enum Completion {
    Completed,
    Denied,
    Invalid,
    Failed,
}

async fn accept(app: &App, attempt: &Attempt, callback: &str) -> Result<(), Completion> {
    if !session_active(app, attempt).await {
        return Err(Completion::Invalid);
    }
    flow::accept_callback(attempt, &attempt.id.to_string(), callback, now_ms()).map_err(|error| {
        if error.code == OAuthFlowErrorCode::AuthorizationDenied {
            Completion::Denied
        } else {
            Completion::Invalid
        }
    })
}

async fn exchange(app: &App, workspace: &Arc<Workspace>, attempt: &Attempt) -> Completion {
    let _route = match attempt.scope.target {
        Some((id, _)) => Some(workspace.pool.auth.host.lock_account(id).await),
        None => None,
    };
    let current = workspace.store.lock().is_ok_and(|store| {
        store.auth.account(attempt.client.kind()) && attempt.scope.current(&store)
    });
    if current
        && let Ok(material) = flow::exchange_material(attempt, &attempt.id.to_string(), now_ms())
    {
        let (pending, callback) = material.into_parts();
        #[cfg(test)]
        if lock(&workspace.work).fixture_exchange {
            return tests::exchange_fixture(app, workspace, attempt).await;
        }
        if let Ok(tokens) = attempt
            .client
            .exchange_code(&pending, callback, now_ms())
            .await
            && commit_tokens(app, workspace, attempt, tokens).await
        {
            return Completion::Completed;
        }
    }
    let _guard = attempt.lock();
    if attempt.active() {
        attempt.finish(Status::Failed);
    }
    Completion::Failed
}

async fn commit_tokens(
    app: &App,
    workspace: &Arc<Workspace>,
    attempt: &Attempt,
    tokens: OAuthTokenSet,
) -> bool {
    let Some(grant) = SignedIn::from_tokens(attempt.client.kind(), tokens) else {
        return false;
    };
    commit_grant(app, workspace, attempt, grant).await
}

async fn commit_grant(
    app: &App,
    workspace: &Arc<Workspace>,
    attempt: &Attempt,
    grant: SignedIn,
) -> bool {
    let Ok(lease) = attempt.scope.binding.lock(app, &attempt.owner).await else {
        return false;
    };
    let saved = attempt.commit(|snapshot| {
        let target = snapshot
            .target_account_id
            .as_deref()
            .map(Uuid::parse_str)
            .transpose()
            .ok()?;
        let mut store = workspace.store.lock().ok()?;
        if grant.method != snapshot.pending.client_kind()
            || !attempt.permits(&store, snapshot)
            || !attempt.scope.permits_destination(&store, &grant)
        {
            return None;
        }
        persist_signed_in(
            workspace,
            &mut store,
            target,
            attempt.scope.link_to,
            grant,
            now_ms(),
        )
    });
    drop(lease);
    if saved {
        attempt
            .scope
            .binding
            .record_sign_in(app, &attempt.owner)
            .await;
    }
    saved
}

async fn receive(
    State(context): State<Arc<Callback>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let respond = |status, message| {
        (
            status,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            message,
        )
            .into_response()
    };
    let invalid_callback = || respond(StatusCode::BAD_REQUEST, "Invalid Relay sign-in response.");
    if crate::auth::browser::one(&headers, "host") != Some(context.host.as_str()) {
        return invalid_callback();
    }
    let Some(query) = query.filter(|q| q.len() < 8 * 1024) else {
        return invalid_callback();
    };
    let mut callback = context.redirect.clone();
    callback.set_query(Some(&query));
    let outcome = match accept(&context.app, &context.attempt, callback.as_str()).await {
        Err(outcome) => outcome,
        Ok(()) => {
            // Once claimed, closing the callback tab must not interrupt the exchange.
            tokio::spawn(async move {
                exchange(&context.app, &context.workspace, &context.attempt).await
            })
            .await
            .unwrap_or(Completion::Failed)
        }
    };
    match outcome {
        Completion::Completed => respond(
            StatusCode::OK,
            "Sign-in complete. Return to Relay Connections.",
        ),
        Completion::Denied => respond(StatusCode::OK, "Sign-in cancelled. You can close this tab."),
        Completion::Invalid => invalid_callback(),
        Completion::Failed => respond(
            StatusCode::BAD_REQUEST,
            "Sign-in was not completed. Return to Relay Connections.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BrowserCallback {
    url: String,
}

pub(super) async fn receive_callback(
    State(app): State<App>,
    axum::Extension(binding): axum::Extension<Binding>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
    http::JsonInput(input): http::JsonInput<BrowserCallback>,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&app, &headers, true).await?;
    let attempt = owned_attempt(&workspace, &owner, id)?;
    if attempt.scope.binding != binding {
        return Err(desktop_auth::required().into());
    }
    let url = Zeroizing::new(input.url);
    match accept(&app, &attempt, url.trim()).await {
        Ok(()) => {
            tokio::spawn(async move { exchange(&app, &workspace, &attempt).await });
        }
        Err(Completion::Denied) => {}
        Err(_) => return Err(invalid().into()),
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn owned_attempt(
    workspace: &Workspace,
    owner: &hmac::Tag,
    id: Uuid,
) -> http::ResponseResult<Arc<Attempt>> {
    workspace
        .work
        .lock()
        .map_err(|_| storage_error())?
        .attempts
        .iter()
        .find(|a| a.id == id && matches_session(&a.owner, owner))
        .cloned()
        .ok_or_else(|| not_found().into())
}

pub(super) async fn status(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, false).await?;
    let attempt = owned_attempt(&workspace, &owner, id)?;
    let _guard = attempt.lock();
    let (status, account_id) = attempt.result();
    Ok(http::success(
        serde_json::json!({ "status": status, "account_id": account_id }),
    ))
}

pub(super) async fn cancel(
    State(s): State<App>,
    headers: HeaderMap,
    http::PathId(id): http::PathId,
) -> http::ResponseResult {
    let (workspace, owner) = authorize(&s, &headers, true).await?;
    let attempt = owned_attempt(&workspace, &owner, id)?;
    let status = if attempt.expires_ms <= now_ms() {
        Status::Expired
    } else {
        Status::Canceled
    };
    let _guard = attempt.lock();
    attempt.finish(status);
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
pub(super) mod tests;
