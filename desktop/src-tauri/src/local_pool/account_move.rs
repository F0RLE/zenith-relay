use super::{
    DesktopState,
    accounts::{
        NativeSecretBackend,
        authority::{ProcessAccountGuard, ProcessAccountLocks, ProcessLockConfig},
        credentials::{CredentialStore, StoredCodexCredentials},
        proxy::saved_account_proxy_url,
        records::new_account_record,
    },
    error::{ErrorCode, LocalPoolError},
    models::{GatewaySettings, LocalAccountRecord, MAX_LOCAL_ACCOUNTS, SignInNetwork},
    profiles::codex,
    runtime::{
        apply_local_gateway_key_scope, current_time_ms, fence_runtime_candidates,
        publish_saved_account_move, routes_have_active_requests,
    },
    store::LocalPoolStore,
};
use crate::launcher::hosted_device::account_move::{Peer, Target};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, future::Future, path::Path, sync::Arc};
use uuid::Uuid;
use zenith_relay_core::{
    PoolMemberKind, PoolRoutingPolicy, WireApi,
    accounts::{
        AccountAuthMode, SecretBackend,
        handoff::{self, Action, Batch, DesktopSettings, ProtectedText, Reply, Selection},
    },
    providers::chatgpt::OAuthClientKind,
};
use zeroize::Zeroizing;

const ESCROW: &str = "account-move:outgoing";
type Result<T> = std::result::Result<T, &'static str>;

trait Transport {
    fn apply(
        &self,
        target: &Target,
        operation: Uuid,
        action: Action,
    ) -> impl Future<Output = Result<Reply>> + Send;
}

impl Transport for Peer {
    async fn apply(&self, target: &Target, operation: Uuid, action: Action) -> Result<Reply> {
        Peer::apply(self, target, operation, action).await
    }
}

struct Secrets<B> {
    backend: Arc<B>,
    credentials: CredentialStore<B>,
}

impl<B: SecretBackend> Secrets<B> {
    fn new(backend: B) -> Self {
        let backend = Arc::new(backend);
        Self {
            credentials: CredentialStore::new(backend.clone()),
            backend,
        }
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub(in crate::local_pool) struct Job {
    id: Uuid,
    target: Target,
    step: Step,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum Step {
    Push {
        reserved: Vec<Reservation>,
        fingerprint: [u8; 32],
    },
    PushCommitted,
    PushRestored {
        code: String,
    },
    Pull {
        selection: Vec<Selection>,
        reserved: Vec<Reservation>,
        fingerprint: Option<[u8; 32]>,
    },
    PullInstalled,
    PullRejected,
}

#[derive(Deserialize, Serialize)]
struct Escrow {
    operation: Uuid,
    target: Target,
    batch: Batch,
    original_rotation: PoolRoutingPolicy,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
struct Reservation {
    id: String,
    principal: String,
    #[serde(default)]
    grant_principal: Option<String>,
}

impl Reservation {
    fn new(row: &LocalAccountRecord, grant: &StoredCodexCredentials) -> Self {
        Self {
            id: row.account.id.clone(),
            principal: row.account.identity.identity_hash.clone(),
            grant_principal: handoff::identity(grant),
        }
    }

    fn matches(&self, row: &LocalAccountRecord) -> bool {
        self.id == row.account.id
            || self.principal == row.account.identity.identity_hash
            || self
                .grant_principal
                .as_ref()
                .is_some_and(|key| row.handoff_principal.as_ref() == Some(key))
    }
}

impl Job {
    pub(in crate::local_pool) fn validate_inventory(
        &self,
        accounts: &[LocalAccountRecord],
    ) -> super::error::Result<()> {
        let reserved = match &self.step {
            Step::Push { reserved, .. } | Step::Pull { reserved, .. } => reserved.as_slice(),
            _ => &[],
        };
        handoff::check_reservations(
            accounts.len(),
            MAX_LOCAL_ACCOUNTS,
            reserved,
            accounts,
            Reservation::matches,
        )
        .map_err(|_| {
            LocalPoolError::new(
                ErrorCode::Conflict,
                "An account move reserves this connection",
            )
        })
    }
}

pub(crate) fn pending(state: &DesktopState) -> Result<Option<Target>> {
    Ok(state
        .store()
        .map_err(storage)?
        .account_move
        .as_ref()
        .map(|job| job.target.clone()))
}

pub(crate) async fn push(
    state: &DesktopState,
    peer: &Peer,
    target: Target,
    selected: &[String],
) -> Result<()> {
    push_to(
        state,
        peer,
        target,
        selected,
        &Secrets::new(NativeSecretBackend),
        &crate::platform::default_codex_home(),
    )
    .await
}

async fn push_to(
    state: &DesktopState,
    peer: &impl Transport,
    target: Target,
    selected: &[String],
    secrets: &Secrets<impl SecretBackend>,
    codex_home: &Path,
) -> Result<()> {
    let _setup = state.setup_guard().await;
    if pending(state)?.is_some() {
        return Err(handoff::PENDING);
    }
    let (ids, settings, rows, routes, original_rotation) = {
        let store = state.store().map_err(storage)?;
        let ids = selected_ids(&store, selected)?;
        let settings = store.gateway().clone();
        let rows: Vec<_> = store
            .accounts()
            .iter()
            .filter(|row| ids.contains(&row.account.id))
            .cloned()
            .collect();
        let routes = settings
            .account_routes
            .iter()
            .filter(|group| ids.contains(&group.selected_account_id))
            .cloned()
            .collect::<Vec<_>>();
        let rotation = settings.pool_routing_for(store.sources(), store.accounts());
        (ids, settings, rows, routes, rotation)
    };
    let runtime = state.gateway.runtime().await;
    let _fences = fence_runtime_candidates(runtime.as_deref(), &ids, &[]);
    let _locks = locks(state, &ids)?;
    if runtime.as_ref().is_some_and(|runtime| {
        routes_have_active_requests(&ids, &runtime.active_member_keys(current_time_ms(), 0))
    }) || codex::account_bindings(&state.profile_backup_root())
        .map_err(storage)?
        .iter()
        .any(|binding| ids.contains(&binding.credential_id))
        || codex::active_managed_account_id(codex_home, &state.profile_backup_root())
            .map_err(storage)?
            .is_some_and(|id| ids.contains(&id))
    {
        return Err(handoff::BUSY);
    }
    let credentials = &secrets.credentials;
    for id in &ids {
        if credentials.has_token_rotation(id).map_err(storage)? {
            return Err(handoff::BUSY);
        }
    }
    let mut rotation = original_rotation
        .members
        .iter()
        .filter(|row| row.kind == PoolMemberKind::Account && ids.contains(&row.id))
        .cloned()
        .collect::<Vec<_>>();
    for row in &mut rotation {
        let card = zenith_relay_core::accounts::AccountRouteGroup::containing(&routes, &row.id)
            .map_or(row.id.as_str(), |group| group.account_ids[0].as_str());
        row.id = handoff::account_uuid(card)?.to_string();
    }
    let batch = Batch {
        accounts: rows
            .iter()
            .map(|row| {
                let grant = credentials
                    .require(&row.account.id)
                    .map_err(|_| handoff::UNSUPPORTED)?;
                to_wire(row, &settings, grant)
            })
            .collect::<Result<_>>()?,
        routes: handoff::remap_routes(&routes, |id| Ok(handoff::account_uuid(id)?.to_string()))?,
        rotation,
    };
    batch.validate()?;
    let reserved = rows
        .iter()
        .zip(&batch.accounts)
        .map(|(row, wire)| Ok(Reservation::new(row, &wire.grant()?)))
        .collect::<Result<Vec<_>>>()?;
    let pending_principals = reserved
        .iter()
        .filter_map(|row| row.grant_principal.clone())
        .collect();
    if Zeroizing::new(serde_json::to_vec(&batch).map_err(storage)?).len()
        > handoff::MAX_BYTES - 1024
    {
        return Err(handoff::INVALID);
    }
    let job = Job {
        id: Uuid::new_v4(),
        target,
        step: Step::Push {
            reserved: reserved.clone(),
            fingerprint: handoff::fingerprint(&batch)?,
        },
    };
    let protected = Escrow {
        operation: job.id,
        target: job.target.clone(),
        batch,
        original_rotation,
    };
    let encoded = Zeroizing::new(serde_json::to_string(&protected).map_err(storage)?);
    {
        let mut store = state.store().map_err(storage)?;
        let before = store.accounts();
        if store.gateway() != &settings
            || rows
                .iter()
                .any(|row| store.account(&row.account.id) != Some(row))
        {
            return Err(handoff::BUSY);
        }
        for reservation in &reserved {
            if before
                .iter()
                .any(|row| !ids.contains(&row.account.id) && reservation.matches(row))
                || store
                    .account_trash()
                    .iter()
                    .any(|row| reservation.matches(&row.record))
            {
                return Err(handoff::CONFLICT);
            }
        }
        ensure_distinct_grants(
            before
                .iter()
                .filter(|row| !ids.contains(&row.account.id))
                .chain(store.account_trash().iter().map(|row| &row.record)),
            &pending_principals,
            credentials,
        )?;
        let keep = before
            .iter()
            .filter(|row| !ids.contains(&row.account.id))
            .cloned()
            .collect();
        let mut gateway = settings;
        if let Some(policy) = &mut gateway.pool_routing {
            policy
                .members
                .retain(|row| row.kind != PoolMemberKind::Account || !ids.contains(&row.id));
        }
        secrets.backend.save(ESCROW, &encoded).map_err(storage)?;
        store
            .commit_account_move(Some((keep, gateway)), Some(job.clone()))
            .map_err(storage)?;
    }
    // Retire the entire group before fallible credential cleanup or network I/O.
    retire(state, runtime.as_deref(), &ids);
    state.oauth_events.emit_state_changed();
    drop(_locks);
    continue_job(state, peer, job, secrets).await
}

#[cfg(windows)]
pub(crate) async fn pull(
    state: &DesktopState,
    peer: &Peer,
    selection: Vec<Selection>,
) -> Result<()> {
    let _setup = state.setup_guard().await;
    pull_from(
        state,
        peer,
        peer.target().await?,
        selection,
        &Secrets::new(NativeSecretBackend),
    )
    .await
}

#[cfg(any(windows, test))]
async fn pull_from(
    state: &DesktopState,
    peer: &impl Transport,
    target: Target,
    selection: Vec<Selection>,
    secrets: &Secrets<impl SecretBackend>,
) -> Result<()> {
    if pending(state)?.is_some() {
        return Err(handoff::PENDING);
    }
    if selection.is_empty() || selection.len() > handoff::MAX_ACCOUNTS {
        return Err(handoff::INVALID);
    }
    let job = Job {
        id: Uuid::new_v4(),
        target,
        step: Step::Pull {
            selection,
            reserved: Vec::new(),
            fingerprint: None,
        },
    };
    write_job(state, Some(job.clone()))?;
    continue_job(state, peer, job, secrets).await
}

pub(crate) async fn resume(state: &DesktopState, peer: &Peer, target: Target) -> Result<()> {
    let _setup = state.setup_guard().await;
    let job = state
        .store()
        .map_err(storage)?
        .account_move
        .clone()
        .filter(|job| job.target == target)
        .ok_or(handoff::UNAVAILABLE)?;
    continue_job(state, peer, job, &Secrets::new(NativeSecretBackend)).await
}

async fn continue_job(
    state: &DesktopState,
    peer: &impl Transport,
    mut job: Job,
    secrets: &Secrets<impl SecretBackend>,
) -> Result<()> {
    if state.store().map_err(storage)?.account_move.as_ref() != Some(&job) {
        return Err(handoff::PENDING);
    }
    match &job.step {
        Step::Push { reserved, .. } => {
            let ids: Vec<_> = reserved.iter().map(|item| item.id.clone()).collect();
            let Escrow { batch, .. } = escrow(&*secrets.backend, &job)?;
            let _locks = locks(state, &ids)?;
            let runtime = state.gateway.runtime().await;
            if let Some(runtime) = &runtime {
                apply_local_gateway_key_scope(state, runtime).map_err(storage)?;
            }
            let credentials = &secrets.credentials;
            for row in &batch.accounts {
                let grant = row.grant()?;
                let id = grant.local_account_id();
                if credentials.has_token_rotation(id).map_err(storage)?
                    || credentials
                        .load(id)
                        .map_err(storage)?
                        .is_some_and(|saved| saved != grant)
                {
                    return Err(handoff::STORAGE);
                }
            }
            for row in &batch.accounts {
                credentials
                    .delete(&handoff::desktop_id(row.id))
                    .map_err(storage)?;
            }
            drop(_locks);
            match peer
                .apply(&job.target, job.id, Action::Receive { batch })
                .await?
            {
                Reply::Committed => {
                    job.step = Step::PushCommitted;
                    write_job(state, Some(job.clone()))?;
                }
                Reply::Rejected { code } => {
                    let mut restored = job.clone();
                    restored.step = Step::PushRestored { code };
                    let saved = escrow(&*secrets.backend, &job)?;
                    restore_source(state, saved, &ids, &job, restored.clone(), credentials)?;
                    job = restored;
                }
                Reply::Parked { .. } => return Err(handoff::PENDING),
            }
        }
        Step::Pull { selection, .. } => {
            match peer
                .apply(
                    &job.target,
                    job.id,
                    Action::Prepare {
                        selection: selection.clone(),
                    },
                )
                .await?
            {
                Reply::Parked { batch } => match install_destination(state, &job, batch, secrets) {
                    Ok(()) => job.step = Step::PullInstalled,
                    Err(handoff::CONFLICT | handoff::INVALID | handoff::UNSUPPORTED)
                        if can_cancel(state)? =>
                    {
                        job.step = Step::PullRejected;
                        write_job(state, Some(job.clone()))?;
                    }
                    Err(error) => return Err(error),
                },
                Reply::Rejected { code } if can_cancel(state)? => {
                    write_job(state, None)?;
                    return Err(rejected(&code));
                }
                Reply::Committed | Reply::Rejected { .. } => return Err(handoff::PENDING),
            }
        }
        _ => {}
    }
    match job.step {
        Step::PushCommitted => {
            #[cfg(windows)]
            {
                let saved = committed_escrow(&*secrets.backend, &job)?;
                for row in &saved.batch.accounts {
                    // A group may have a legacy per-method directory as well as
                    // its current card profile. Remove both, but only after the
                    // receiver committed the exact protected batch. No browser
                    // data is added to that batch or recreated at the receiver.
                    let profile = super::commands::oauth::window::private_profile
                        ::ArchivedSignInProfile::archive(
                            &state.data_root(),
                            &handoff::desktop_id(row.id),
                        )
                        .map_err(storage)?;
                    if let Some(profile) = profile {
                        profile.commit().await.map_err(storage)?;
                    }
                }
            }
            secrets.backend.delete(ESCROW).map_err(storage)?;
            write_job(state, None)
        }
        Step::PushRestored { code } => {
            publish_saved_account_move(state).await.map_err(storage)?;
            secrets.backend.delete(ESCROW).map_err(storage)?;
            write_job(state, None)?;
            Err(rejected(&code))
        }
        Step::PullInstalled => {
            publish_saved_account_move(state).await.map_err(storage)?;
            if !matches!(
                peer.apply(&job.target, job.id, Action::Finish).await?,
                Reply::Committed
            ) {
                return Err(handoff::PENDING);
            }
            write_job(state, None)
        }
        Step::PullRejected => {
            if !matches!(
                peer.apply(&job.target, job.id, Action::Cancel).await?,
                Reply::Rejected { .. }
            ) {
                return Err(handoff::PENDING);
            }
            write_job(state, None)?;
            Err(handoff::CONFLICT)
        }
        _ => Err(handoff::PENDING),
    }
}

fn install_destination<B: SecretBackend>(
    state: &DesktopState,
    job: &Job,
    batch: Batch,
    secrets: &Secrets<B>,
) -> Result<()> {
    let Step::Pull {
        selection,
        reserved,
        fingerprint,
    } = &job.step
    else {
        return Err(handoff::INVALID);
    };
    match (reserved.is_empty(), fingerprint) {
        (true, None) => batch.validate()?,
        (false, Some(saved)) => batch.validate_reserved(saved)?,
        _ => return Err(handoff::PENDING),
    }
    // All methods belong to a selected card; never install an unexpected row.
    let group_ids = batch
        .routes
        .iter()
        .flat_map(|group| &group.account_ids)
        .collect::<HashSet<_>>();
    let roots: HashSet<_> = batch
        .routes
        .iter()
        .map(|group| group.selected_account_id.clone())
        .chain(
            batch
                .accounts
                .iter()
                .map(|row| row.id.to_string())
                .filter(|id| !group_ids.contains(id)),
        )
        .collect();
    if roots != selection.iter().map(|item| item.id.to_string()).collect() {
        return Err(handoff::INVALID);
    }
    let mut ids: Vec<_> = batch
        .accounts
        .iter()
        .map(|row| handoff::desktop_id(row.id))
        .collect();
    ids.sort_unstable();
    let _locks = locks(state, &ids)?;
    let mut store = state.store().map_err(storage)?;
    if store.account_move.as_ref() != Some(job) {
        return Err(handoff::PENDING);
    }
    let rows = materialize_rows(&batch, false)?;
    let reservations: Vec<_> = rows
        .iter()
        .map(|(row, grant)| Reservation::new(row, grant))
        .collect();
    let credentials = &secrets.credentials;
    ensure_no_conflicts(&store, &reservations)?;
    ensure_distinct_grants(existing_grants(&store), &principals(&rows), credentials)?;
    for (row, grant) in &rows {
        let id = &row.account.id;
        let saved = credentials.load(id).map_err(storage)?;
        if credentials.has_token_rotation(id).map_err(storage)?
            || saved
                .as_ref()
                .is_some_and(|saved| reserved.is_empty() || saved != grant)
        {
            return Err(if reserved.is_empty() {
                handoff::CONFLICT
            } else {
                handoff::STORAGE
            });
        }
    }
    if reserved.is_empty() {
        let mut staged = job.clone();
        staged.step = Step::Pull {
            selection: selection.clone(),
            reserved: reservations,
            fingerprint: Some(handoff::fingerprint(&batch)?),
        };
        store
            .commit_account_move(None, Some(staged))
            .map_err(storage)?;
    } else if reserved != &reservations {
        return Err(handoff::PENDING);
    }
    let mut done = job.clone();
    done.step = Step::PullInstalled;
    install(&mut store, batch, rows, done, credentials, None)
}

fn restore_source(
    state: &DesktopState,
    saved: Escrow,
    ids: &[String],
    job: &Job,
    restored: Job,
    credentials: &CredentialStore<impl SecretBackend>,
) -> Result<()> {
    let Step::Push { reserved, .. } = &job.step else {
        return Err(handoff::INVALID);
    };
    let Escrow {
        batch,
        original_rotation,
        ..
    } = saved;
    let _locks = locks(state, ids)?;
    let mut store = state.store().map_err(storage)?;
    if store.account_move.as_ref() != Some(job) {
        return Err(handoff::PENDING);
    }
    let rows = materialize_rows(&batch, true)?;
    if !rows
        .iter()
        .map(|(row, grant)| Reservation::new(row, grant))
        .eq(reserved.iter().cloned())
    {
        return Err(handoff::PENDING);
    }
    ensure_no_conflicts(&store, reserved)?;
    ensure_distinct_grants(existing_grants(&store), &principals(&rows), credentials)?;
    install(
        &mut store,
        batch,
        rows,
        restored,
        credentials,
        Some(&original_rotation),
    )
}

fn install(
    store: &mut LocalPoolStore,
    batch: Batch,
    rows: Vec<(LocalAccountRecord, StoredCodexCredentials)>,
    job: Job,
    credentials: &CredentialStore<impl SecretBackend>,
    original_rotation: Option<&PoolRoutingPolicy>,
) -> Result<()> {
    let mut gateway = store.gateway().clone();
    let converted = handoff::remap_routes(&batch.routes, |id| {
        Ok(handoff::desktop_id(handoff::account_uuid(id)?))
    })?;
    let mut rotation = gateway.pool_routing_for(store.sources(), store.accounts());
    if let Some(before) = original_rotation {
        let ids = rows
            .iter()
            .map(|(row, _)| row.account.id.as_str())
            .collect();
        handoff::restore_rotation(&mut rotation, before, &ids);
    }
    rotation.validate().map_err(|_| handoff::INVALID)?;
    gateway.pool_routing = Some(rotation);
    gateway.account_routes.extend(converted);
    gateway.validate().map_err(|_| handoff::INVALID)?;
    let mut next = store.accounts().to_vec();
    for (row, grant) in rows {
        credentials.save(&grant).map_err(storage)?;
        next.push(row);
    }
    store
        .commit_account_move(Some((next, gateway)), Some(job))
        .map_err(storage)
}

fn materialize_rows(
    batch: &Batch,
    restoring: bool,
) -> Result<Vec<(LocalAccountRecord, StoredCodexCredentials)>> {
    batch
        .accounts
        .iter()
        .map(|row| from_wire(row, restoring))
        .collect()
}

fn from_wire(
    row: &handoff::Account,
    restoring: bool,
) -> Result<(LocalAccountRecord, StoredCodexCredentials)> {
    let mut grant = row.grant()?;
    let proxy = row.proxy.as_ref().map(ProtectedText::expose);
    // Carry the effective route, not an inheritance link to the other pool.
    // Materialization must be identical across retries even if settings change.
    if !restoring && (grant.proxy_url() != proxy || proxy.is_none() && !grant.bypass_common_proxy())
    {
        grant = grant
            .with_proxy_route(proxy.map(str::to_owned), proxy.is_none())
            .map_err(|_| handoff::INVALID)?;
    }
    let mut record = new_account_record(
        &grant,
        row.desktop
            .as_ref()
            .map_or(AccountAuthMode::OAuth, |saved| saved.auth_mode),
        row.desktop
            .as_ref()
            .map_or_else(Vec::new, |saved| saved.models.clone()),
        0,
        row.created_at_ms,
    )
    .map_err(|_| handoff::INVALID)?;
    record.account.label = row.label.clone();
    record.account.enabled = row.enabled;
    record.account.in_pool = restoring && row.in_pool;
    record.account.draining = row.draining;
    record.account.auth_state = row.auth;
    record.account.health = row.health;
    record.account.quota = row.quota.clone();
    record.account.subscription = row.subscription.clone();
    record.account.last_error_code = row.last_error.clone();
    record.hosted_note = row.note.as_ref().map(|value| value.expose().to_owned());
    record.imported_proxy_endpoint = row.imported_proxy_endpoint.clone();
    record.discovered_models = row.models.clone();
    record.allowed_models = row.allowed_models.clone();
    record.excluded_models = row.excluded_models.clone();
    record.purchase_cost_micro_usd = row.purchase_cost_micro_usd;
    record.sale_pricing.clone_from(&row.sale_pricing);
    record.quota_limits = row.quota_limits;
    record.image_pool_enabled =
        record.account.in_pool && grant.oauth_client_kind() == OAuthClientKind::Codex;
    if let Some(saved) = &row.desktop {
        record.account.identity = saved.identity.clone();
        record.provider_family = saved.provider_family.clone();
        record.wire_api = saved.wire_api;
        if restoring {
            record.image_pool_enabled = saved.image_pool_enabled;
        }
        record.priority = saved.priority;
        record.weight = saved.weight;
        record.account.tags = saved.tags.clone();
        record.account.last_used_at_ms = saved.last_used_at_ms;
        record.cooldowns = saved.cooldowns.clone();
        record.consecutive_failures = saved.consecutive_failures;
        record.sign_in_network =
            saved
                .sign_in_network
                .as_ref()
                .map(|(from_file, hint)| SignInNetwork {
                    from_file: *from_file,
                    hint: hint.clone(),
                });
        record.client_auth_status = saved.client_auth_status.clone();
        record.last_client_login_redirect_at_ms = saved.last_client_login_redirect_at_ms;
    } else {
        record.wire_api = WireApi::Responses;
    }
    Ok((record, grant))
}

fn to_wire(
    record: &LocalAccountRecord,
    settings: &GatewaySettings,
    grant: StoredCodexCredentials,
) -> Result<handoff::Account> {
    let row = &record.account;
    let id = handoff::account_uuid(&row.id)?;
    if row.id != handoff::desktop_id(id) || record.recovery.is_some() {
        return Err(handoff::UNSUPPORTED);
    }
    let proxy = saved_account_proxy_url(settings, &grant)
        .map_err(|_| handoff::UNSUPPORTED)?
        .map(ProtectedText::new);
    if settings.account_proxy_required && proxy.is_none() {
        return Err(handoff::UNSUPPORTED);
    }
    Ok(handoff::Account {
        id,
        label: row.label.clone(),
        credential: ProtectedText::new(grant.to_secret_json().map_err(storage)?),
        proxy,
        note: record.hosted_note.clone().map(ProtectedText::new),
        imported_proxy_endpoint: record.imported_proxy_endpoint.clone(),
        created_at_ms: row.created_at_ms,
        authorized_at_ms: grant.issued_at_ms(),
        enabled: row.enabled,
        in_pool: row.in_pool,
        draining: row.draining,
        auth: row.auth_state,
        health: row.health,
        last_error: row.last_error_code.clone(),
        models: record.discovered_models.clone(),
        allowed_models: record.allowed_models.clone(),
        excluded_models: record.excluded_models.clone(),
        purchase_cost_micro_usd: record.purchase_cost_micro_usd,
        quota: row.quota.clone(),
        sale_pricing: record.sale_pricing.clone(),
        quota_limits: record.quota_limits,
        subscription: row.subscription.clone(),
        desktop: Some(DesktopSettings {
            identity: row.identity.clone(),
            auth_mode: row.auth_mode,
            provider_family: record.provider_family.clone(),
            wire_api: record.wire_api,
            models: record.models.clone(),
            image_pool_enabled: record.image_pool_enabled,
            priority: record.priority,
            weight: record.weight,
            tags: row.tags.clone(),
            last_used_at_ms: row.last_used_at_ms,
            cooldowns: record.cooldowns.clone(),
            consecutive_failures: record.consecutive_failures,
            sign_in_network: record
                .sign_in_network
                .as_ref()
                .map(|network| (network.from_file, network.hint.clone())),
            client_auth_status: record.client_auth_status.clone(),
            last_client_login_redirect_at_ms: record.last_client_login_redirect_at_ms,
        }),
    })
}

fn selected_ids(store: &LocalPoolStore, selected: &[String]) -> Result<Vec<String>> {
    handoff::expand_selection(
        selected,
        |id| {
            let scope = store.gateway().account_route_scope(id);
            (scope.selected_id() == id).then(|| scope.connection_ids().map(str::to_owned))
        },
        |id| store.account(id).is_some(),
    )
}

fn ensure_no_conflicts(store: &LocalPoolStore, reserved: &[Reservation]) -> Result<()> {
    handoff::check_reservations(
        store.accounts().len(),
        MAX_LOCAL_ACCOUNTS,
        reserved,
        existing_grants(store),
        Reservation::matches,
    )
}

fn existing_grants(store: &LocalPoolStore) -> impl Iterator<Item = &LocalAccountRecord> {
    store
        .accounts()
        .iter()
        .chain(store.account_trash().iter().map(|row| &row.record))
}

fn principals(rows: &[(LocalAccountRecord, StoredCodexCredentials)]) -> HashSet<String> {
    rows.iter()
        .filter_map(|(_, grant)| handoff::identity(grant))
        .collect()
}

fn ensure_distinct_grants<'a>(
    existing: impl Iterator<Item = &'a LocalAccountRecord>,
    principals: &HashSet<String>,
    credentials: &CredentialStore<impl SecretBackend>,
) -> Result<()> {
    for row in existing {
        if credentials
            .load(&row.account.id)
            .map_err(storage)?
            .as_ref()
            .and_then(handoff::identity)
            .is_some_and(|principal| principals.contains(&principal))
        {
            return Err(handoff::CONFLICT);
        }
    }
    Ok(())
}

fn locks(state: &DesktopState, ids: &[String]) -> Result<Vec<ProcessAccountGuard>> {
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .map_err(storage)?;
    ids.iter()
        .map(|id| locks.try_acquire(id).map_err(storage)?.ok_or(handoff::BUSY))
        .collect()
}

#[cfg(windows)]
fn committed_escrow(backend: &impl SecretBackend, job: &Job) -> Result<Escrow> {
    if !matches!(job.step, Step::PushCommitted) {
        return Err(handoff::INVALID);
    }
    let secret = Zeroizing::new(
        backend
            .load(ESCROW)
            .map_err(storage)?
            .ok_or(handoff::STORAGE)?,
    );
    let saved: Escrow = serde_json::from_str(&secret).map_err(storage)?;
    if saved.operation != job.id || saved.target != job.target {
        return Err(handoff::STORAGE);
    }
    // The receiving side committed this batch. Keep the retry durable until
    // local profile deletion finishes; browser storage is not a transfer field.
    saved.batch.validate()?;
    Ok(saved)
}

fn escrow(backend: &impl SecretBackend, job: &Job) -> Result<Escrow> {
    let Step::Push {
        reserved,
        fingerprint,
    } = &job.step
    else {
        return Err(handoff::INVALID);
    };
    let secret = Zeroizing::new(
        backend
            .load(ESCROW)
            .map_err(storage)?
            .ok_or(handoff::STORAGE)?,
    );
    let saved: Escrow = serde_json::from_str(&secret).map_err(storage)?;
    if saved.operation != job.id
        || saved.target != job.target
        || reserved.is_empty()
        || !saved
            .batch
            .accounts
            .iter()
            .map(|row| handoff::desktop_id(row.id))
            .eq(reserved.iter().map(|item| item.id.clone()))
    {
        return Err(handoff::STORAGE);
    }
    saved
        .batch
        .validate_reserved(fingerprint)
        .map_err(storage)?;
    Ok(saved)
}

fn write_job(state: &DesktopState, job: Option<Job>) -> Result<()> {
    state
        .store()
        .map_err(storage)?
        .commit_account_move(None, job)
        .map_err(storage)
}

fn can_cancel(state: &DesktopState) -> Result<bool> {
    Ok(state
        .store()
        .map_err(storage)?
        .account_move
        .as_ref()
        .is_some_and(|job| matches!(&job.step, Step::Pull { reserved, .. } if reserved.is_empty())))
}

fn retire(
    state: &DesktopState,
    runtime: Option<&zenith_relay_core::GatewayRuntime>,
    ids: &[String],
) {
    for id in ids {
        if let Some(runtime) = runtime {
            runtime.remove_candidate(id);
        }
        state.token_authority().remove(id);
        state.remove_account_refresh(id);
    }
}

fn storage(_: impl Sized) -> &'static str {
    handoff::STORAGE
}

fn rejected(code: &str) -> &'static str {
    match code {
        handoff::UNSUPPORTED => handoff::UNSUPPORTED,
        handoff::INVALID => handoff::INVALID,
        handoff::BUSY => handoff::BUSY,
        _ => handoff::CONFLICT,
    }
}

#[cfg(test)]
mod tests;
