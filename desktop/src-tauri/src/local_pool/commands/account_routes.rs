use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, StoredCodexCredentials, credential_local_error},
        records::validate_pool_account,
    },
    error::{CommandError, ErrorCode, ErrorDiagnostics, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord},
    runtime::{routes_have_active_requests, sync_account_scheduling_resources},
    state::DesktopState,
};
use std::{cell::OnceCell, collections::BTreeMap, time::Instant};
use tauri::State;
use zenith_relay_core::{
    accounts::{
        AccountAuthMode, AccountAuthState, AccountRouteGroup, FreshCardLogin, TokenVersion,
        associate_account_route_groups, select_account_route_group,
    },
    automations::{AccountSelector, WakeTask},
    providers::chatgpt::OAuthClientKind,
    providers::connectors::{AccountAction, AuthPurpose},
};

type AccountRouteIdentity = zenith_relay_core::accounts::AccountRouteIdentity<OAuthClientKind>;

fn conflict(message: &'static str) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Conflict, message)
}

fn route_is_linked(gateway: &GatewaySettings, current: &str, next: &str) -> bool {
    gateway
        .account_route_group(current)
        .is_some_and(|group| group.contains(next))
}

fn restore_route_records(
    current: &mut [LocalAccountRecord],
    previous: &[LocalAccountRecord],
) -> Result<()> {
    zenith_relay_core::accounts::management::restore_route_records(current, previous)
        .map_err(|message| LocalPoolError::new(ErrorCode::RecoveryRequired, message))
}

fn original_login_email(
    record: &LocalAccountRecord,
    credentials: &StoredCodexCredentials,
) -> Option<String> {
    let claims = zenith_relay_core::accounts::decode_unverified_jwt_payload::<serde_json::Value>(
        credentials.id_token()?,
    )?;
    let email = claims
        .get("email")
        .or_else(|| claims.get("https://api.openai.com/profile")?.get("email"))?
        .as_str()?;
    // Pin the original sign-in email to its saved identity, not editable login notes.
    let identity = crate::local_pool::accounts::records::credential_identity_hash(
        credentials.oauth_client_kind(),
        credentials.provider_account_id()?,
        credentials.provider_user_id(),
        Some(email),
    );
    (identity == record.account.identity.identity_hash && !email.trim().is_empty())
        .then(|| email.trim().to_ascii_lowercase())
}

pub(in crate::local_pool) fn route_identity(
    record: &LocalAccountRecord,
    credentials: &StoredCodexCredentials,
) -> AccountRouteIdentity {
    credentials.route_identity(original_login_email(record, credentials))
}

struct RouteIdentityEntry<'a> {
    record: &'a LocalAccountRecord,
    identity: OnceCell<Result<AccountRouteIdentity>>,
}

// One operation retains identity facts and read errors, never the grants.
struct RouteIdentityReads<'a, F> {
    entries: BTreeMap<&'a str, RouteIdentityEntry<'a>>,
    read: F,
}

impl<'a, F: Fn(&LocalAccountRecord) -> Result<AccountRouteIdentity>> RouteIdentityReads<'a, F> {
    fn new(accounts: &'a [LocalAccountRecord], read: F) -> Self {
        let entries = accounts
            .iter()
            .filter(|record| record.recovery.is_none())
            .map(|record| {
                (
                    record.account.id.as_str(),
                    RouteIdentityEntry {
                        record,
                        identity: OnceCell::new(),
                    },
                )
            })
            .collect();
        Self { entries, read }
    }

    fn require(&self, account_id: &str) -> Result<&AccountRouteIdentity> {
        let entry = self
            .entries
            .get(account_id)
            .ok_or_else(|| conflict("Account is unavailable"))?;
        entry
            .identity
            .get_or_init(|| (self.read)(entry.record))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn associate(
        &self,
        gateway: &GatewaySettings,
        current: &str,
        next: &str,
    ) -> Result<AccountRouteGroup> {
        associate_account_route_groups(
            &gateway.account_routes,
            current,
            next,
            |id| self.require(id),
            conflict,
        )
    }
}

// Only a fresh login may extend a scoped SIWC pair. Both native methods
// must independently identify the same workspace and user.
fn scoped_pair_matches(
    source: &AccountRouteIdentity,
    peer: &AccountRouteIdentity,
    candidate: &AccountRouteIdentity,
) -> bool {
    source.matches_scoped_card_login(peer)
        && source.matches_scoped_card_login(candidate)
        && peer.same_owner(candidate)
}

pub(super) fn card_peer<'a>(gateway: &'a GatewaySettings, source: &str) -> Option<&'a str> {
    let group = gateway.account_route_group(source)?;
    if group.selected_account_id != source || group.account_ids.len() != 2 {
        return None;
    }
    group
        .account_ids
        .iter()
        .find(|id| *id != source)
        .map(String::as_str)
}

fn current_route_identity(
    record: &LocalAccountRecord,
    grant: StoredCodexCredentials,
) -> Result<AccountRouteIdentity> {
    if grant.local_account_id() != record.account.id
        || grant.token_version() != record.account.token_version()
        || record
            .oauth_client_kind
            .is_some_and(|kind| kind != grant.oauth_client_kind())
    {
        return Err(conflict("The linked sign-in changed"));
    }
    Ok(route_identity(record, &grant))
}

pub(super) fn verify_route_source(
    gateway: &GatewaySettings,
    records: &[LocalAccountRecord],
    source: &str,
    candidate: &LocalAccountRecord,
    credentials: &StoredCodexCredentials,
    load: impl Fn(&str) -> Result<StoredCodexCredentials>,
) -> Result<()> {
    let reads = RouteIdentityReads::new(records, |record| {
        current_route_identity(record, load(&record.account.id)?)
    });
    let source_identity = reads.require(source)?;
    let mut owners = gateway
        .account_route_scope(source)
        .connection_ids()
        .map(|id| reads.require(id))
        .collect::<Result<Vec<_>>>()?;
    let candidate = route_identity(candidate, credentials);
    owners.push(&candidate);
    if let Err(message) = zenith_relay_core::accounts::validate_account_route_principals(&owners) {
        let allowed = match gateway.account_route_group(source) {
            None => source_identity.matches_scoped_card_login(&candidate),
            Some(_) => match card_peer(gateway, source) {
                Some(id) => scoped_pair_matches(source_identity, reads.require(id)?, &candidate),
                None => false,
            },
        };
        if allowed {
            return Ok(());
        }
        return Err(conflict(message).with_diagnostic(ErrorDiagnostics {
            reason: Some("card_identity_unconfirmed".into()),
            ..Default::default()
        }));
    }
    Ok(())
}

#[cfg(test)]
fn validate_route_connection(
    connections: &[(&LocalAccountRecord, StoredCodexCredentials)],
    candidate: &LocalAccountRecord,
    credentials: &StoredCodexCredentials,
) -> Result<()> {
    zenith_relay_core::accounts::validate_account_route_connection(
        connections
            .iter()
            .map(|(record, credentials)| route_identity(record, credentials)),
        &route_identity(candidate, credentials),
    )
    .map_err(conflict)
}

struct SavedRouteCandidate<'a> {
    id: &'a str,
    kind: OAuthClientKind,
    group_id: &'a str,
    usable: bool,
}

fn preferred_route_candidates<'a>(
    candidates: impl IntoIterator<Item = SavedRouteCandidate<'a>>,
    client_kind: Option<OAuthClientKind>,
) -> Result<Vec<String>> {
    let mut preferred: Vec<SavedRouteCandidate<'_>> = Vec::new();
    for candidate in candidates {
        if let Some(existing) = preferred.iter_mut().find(|existing| {
            existing.group_id == candidate.group_id && existing.kind == candidate.kind
        }) {
            if !existing.usable && candidate.usable {
                *existing = candidate;
            }
        } else {
            preferred.push(candidate);
        }
    }
    if client_kind.is_some() && preferred.len() > 1 {
        return Err(conflict(
            "Multiple saved connections match this account and sign-in method",
        ));
    }
    Ok(preferred
        .into_iter()
        .map(|candidate| candidate.id.to_owned())
        .collect())
}

fn saved_route_candidates(
    accounts: &[LocalAccountRecord],
    gateway: &GatewaySettings,
    account_id: &str,
    client_kind: Option<OAuthClientKind>,
    require_grant: impl Fn(&str) -> Result<StoredCodexCredentials>,
) -> Result<Vec<String>> {
    if !gateway.account_route_is_selected(account_id) {
        return Err(conflict(
            "The selected account route changed; refresh and try again",
        ));
    }
    let identities = RouteIdentityReads::new(accounts, |record| {
        let grant = require_grant(&record.account.id)?;
        Ok(route_identity(record, &grant))
    });
    if let Some(source) = gateway.account_route_group(account_id) {
        for id in &source.account_ids {
            identities.require(id)?;
        }
    } else {
        identities.require(account_id)?;
    }
    let mut compatible_groups = BTreeMap::new();
    let candidates = accounts.iter().filter_map(|record| {
        let id = record.account.id.as_str();
        if id == account_id || record.recovery.is_some() {
            return None;
        }
        let kind = identities.require(id).ok()?.client_kind;
        if !zenith_relay_core::providers::access::AuthSwitches::desktop_account(kind)
            || client_kind.is_some_and(|requested| requested != kind)
        {
            return None;
        }
        let group_id = gateway
            .account_cards
            .id(id)
            .unwrap_or_else(|| gateway.account_route_scope(id).selected_id());
        // Every candidate from this group shares the same set of checked grants.
        let compatible = compatible_groups
            .entry(group_id)
            .or_insert_with(|| identities.associate(gateway, account_id, id).is_ok());
        compatible.then_some(SavedRouteCandidate {
            id,
            kind,
            group_id,
            usable: matches!(
                record.account.auth_state,
                zenith_relay_core::accounts::AccountAuthState::Active
            ),
        })
    });
    preferred_route_candidates(candidates, client_kind)
}

#[tauri::command]
pub async fn local_account_route_candidates(
    account_id: String,
    client_kind: Option<OAuthClientKind>,
    state: State<'_, DesktopState>,
) -> std::result::Result<Vec<String>, CommandError> {
    let (accounts, gateway) = {
        let store = state.store()?;
        (store.accounts().to_vec(), store.gateway().clone())
    };
    let candidates = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>> {
        let credentials = CredentialStore::from_backend(NativeSecretBackend);
        saved_route_candidates(&accounts, &gateway, &account_id, client_kind, |id| {
            credentials.require(id).map_err(credential_local_error)
        })
    })
    .await
    .map_err(|_| conflict("Could not inspect account connections"))??;
    Ok(candidates)
}

#[cfg(test)]
fn select_records(
    accounts: &mut [LocalAccountRecord],
    gateway: &mut GatewaySettings,
    current: &str,
    next: &str,
    attach: bool,
    next_kind: OAuthClientKind,
) -> Result<Vec<String>> {
    let attach = attach && !route_is_linked(gateway, current, next);
    let group = select_account_route_group(&gateway.account_routes, current, next, attach)
        .map_err(conflict)?;
    let ids = group.account_ids.clone();
    select_group_records(accounts, gateway, current, next_kind, group)?;
    Ok(ids)
}

fn select_group_records(
    accounts: &mut [LocalAccountRecord],
    gateway: &mut GatewaySettings,
    current: &str,
    next_kind: OAuthClientKind,
    group: AccountRouteGroup,
) -> Result<()> {
    let selected = group.selected_account_id.clone();
    zenith_relay_core::accounts::management::select_route_records(
        accounts,
        &mut gateway.account_routes,
        &mut gateway.pool_routing,
        current,
        next_kind,
        group,
    )
    .map_err(conflict)?;
    gateway.account_cards.keep_source(current, &selected);
    Ok(())
}

fn select_automation_route(
    tasks: &mut [WakeTask],
    route_ids: &[String],
    destination: &LocalAccountRecord,
    next_kind: OAuthClientKind,
) -> Result<()> {
    zenith_relay_core::automations::select_automation_route(
        tasks,
        route_ids,
        &destination.account.id,
        &destination.wake_model_inventory(),
        next_kind,
        super::current_time_ms(),
    )
    .map_err(conflict)
}

#[tauri::command]
pub async fn select_local_account_route(
    account_id: String,
    connection_id: String,
    attach: bool,
    quota_only: Option<bool>,
    state: State<'_, DesktopState>,
) -> std::result::Result<(), CommandError> {
    select_account_route(
        &state,
        account_id,
        connection_id,
        attach,
        quota_only.unwrap_or_default(),
    )
    .await
}

struct PreparedAccountRoute {
    expected_groups: Vec<AccountRouteGroup>,
    group: AccountRouteGroup,
    selected_kind: OAuthClientKind,
    scoped_login: Option<CompletedCardSignIn>,
}

/// One native sign-in launched from a SIWC card. Never persisted, supplied
/// by the renderer, or reused for another grant or another card.
pub(in crate::local_pool) struct CompletedCardSignIn {
    source: (String, TokenVersion),
    peer: Option<(String, TokenVersion)>,
    destination: (String, TokenVersion),
    purpose: AuthPurpose,
    completed: Instant,
}

pub(super) struct CardAnchor<'a> {
    pub source: &'a str,
    pub version: TokenVersion,
    pub peer: Option<(String, TokenVersion)>,
    pub purpose: AuthPurpose,
    pub completed: Instant,
}

pub(super) fn remember_card_sign_in(
    state: &DesktopState,
    anchor: Option<CardAnchor<'_>>,
    destination: &LocalAccountRecord,
) {
    let source_id = anchor.as_ref().map(|a| a.source);
    let completed = anchor.and_then(|anchor| {
        let CardAnchor {
            source: id,
            version,
            peer,
            purpose,
            completed,
        } = anchor;
        let store = state.store().ok()?;
        let source = store.account(id)?;
        let same_card = match &peer {
            Some((other, revision)) => {
                card_peer(store.gateway(), id) == Some(other.as_str())
                    && store.account(other)?.account.token_version() == *revision
            }
            None => store.gateway().account_route_group(id).is_none(),
        };
        if source.oauth_client_kind != Some(OAuthClientKind::Siwc)
            || source.account.token_version() != version
            || !same_card
            || completed.elapsed() >= FreshCardLogin::<TokenVersion>::LIFETIME
            || !matches!(
                destination.oauth_client_kind,
                Some(OAuthClientKind::ExcelBps | OAuthClientKind::Codex)
            )
            || store
                .gateway()
                .account_route_group(&destination.account.id)
                .is_some()
        {
            return None;
        }
        Some(CompletedCardSignIn {
            source: (id.to_owned(), version),
            peer,
            destination: (
                destination.account.id.clone(),
                destination.account.token_version(),
            ),
            purpose,
            completed,
        })
    });
    let mut pending = zenith_relay_core::poison::mutex(&state.completed_card_sign_ins);
    pending.retain(|login| {
        login.fresh()
            && Some(login.source.0.as_str()) != source_id
            && login.destination.0 != destination.account.id
            && login.source.0 != destination.account.id
    });
    pending.extend(completed);
}

impl CompletedCardSignIn {
    fn link(
        &self,
        gateway: &GatewaySettings,
        identities: &RouteIdentityReads<
            '_,
            impl Fn(&LocalAccountRecord) -> Result<AccountRouteIdentity>,
        >,
    ) -> Result<Option<AccountRouteGroup>> {
        let (source, destination) = (self.source.0.as_str(), self.destination.0.as_str());
        let owner = identities.require(source)?;
        let incoming = identities.require(destination)?;
        if let Some((peer, _)) = &self.peer {
            if card_peer(gateway, source) != Some(peer.as_str())
                || gateway.account_route_group(destination).is_some()
                || !scoped_pair_matches(owner, identities.require(peer)?, incoming)
            {
                return Ok(None);
            }
            return select_account_route_group(&gateway.account_routes, source, destination, true)
                .map(Some)
                .map_err(conflict);
        }
        Ok(FreshCardLogin {
            source: (source, self.source.1),
            destination: (destination, self.destination.1),
            completed: self.completed,
        }
        .link(
            &gateway.account_routes,
            (source, self.source.1, owner),
            (destination, self.destination.1, incoming),
        ))
    }

    fn take_for(state: &DesktopState, source: &str, destination: &str) -> Option<Self> {
        let mut pending = zenith_relay_core::poison::mutex(&state.completed_card_sign_ins);
        let index = pending
            .iter()
            .position(|login| login.source.0 == source && login.destination.0 == destination)?;
        Some(pending.swap_remove(index))
    }

    fn fresh(&self) -> bool {
        self.completed.elapsed() < FreshCardLogin::<TokenVersion>::LIFETIME
    }

    fn is_current(&self, accounts: &[LocalAccountRecord]) -> bool {
        self.fresh()
            && [&self.source, &self.destination]
                .into_iter()
                .chain(self.peer.as_ref())
                .all(|(id, version)| {
                    accounts.iter().any(|record| {
                        id == &record.account.id
                            && *version == record.account.token_version()
                            && record.account.auth_mode == AccountAuthMode::OAuth
                            && record.account.auth_state == AccountAuthState::Active
                            && record.recovery.is_none()
                    })
                })
    }

    fn matches(
        &self,
        source: &LocalAccountRecord,
        original: &StoredCodexCredentials,
        destination: &LocalAccountRecord,
        incoming: &StoredCodexCredentials,
    ) -> bool {
        let matches_grant = |(id, version): &(String, TokenVersion),
                             record: &LocalAccountRecord,
                             grant: &StoredCodexCredentials| {
            id == &record.account.id
                && id == grant.local_account_id()
                && *version == grant.token_version()
                && record.oauth_client_kind == Some(grant.oauth_client_kind())
        };
        matches_grant(&self.source, source, original)
            && matches_grant(&self.destination, destination, incoming)
            && original.oauth_client_kind() == OAuthClientKind::Siwc
            && original
                .siwc_registration()
                .is_some_and(|r| !r.requires_reauthentication)
            && matches!(
                incoming.oauth_client_kind(),
                OAuthClientKind::ExcelBps | OAuthClientKind::Codex
            )
            && incoming.has_oauth()
    }
}

struct RouteChange {
    attach: bool,
    quota_only: bool,
    completed: Option<CompletedCardSignIn>,
}

fn prepare_account_route(
    old_accounts: &[LocalAccountRecord],
    old_gateway: GatewaySettings,
    account_id: &str,
    connection_id: &str,
    change: RouteChange,
    require_grant: impl Fn(&str) -> Result<StoredCodexCredentials>,
) -> Result<Option<PreparedAccountRoute>> {
    let RouteChange {
        attach,
        quota_only,
        completed,
    } = change;
    if let Some(login) = &completed {
        let purpose = if quota_only {
            AuthPurpose::ReadQuota
        } else {
            AuthPurpose::Attach
        };
        if !attach || login.purpose != purpose {
            return Err(conflict("The original sign-in has a different purpose"));
        }
    }
    // The renderer may still have the snapshot from before association.
    // Existing membership is authoritative; another group's connection remains an attach.
    let attach = attach && !route_is_linked(&old_gateway, account_id, connection_id);
    if quota_only && !attach {
        return if old_gateway.account_route_is_selected(account_id) {
            Ok(None)
        } else {
            Err(conflict(
                "The selected account route changed; refresh and try again",
            ))
        };
    }
    let owner = attach.then(|| require_grant(account_id)).transpose()?;
    let next_credentials = require_grant(connection_id)?;
    let owner_record = old_accounts
        .iter()
        .find(|account| account.account.id == account_id)
        .ok_or_else(|| conflict("Account route was not found"))?;
    let destination = old_accounts
        .iter()
        .find(|a| a.account.id == connection_id)
        .ok_or_else(|| conflict("Account route was not found"))?;
    destination.authorize_grant(
        &next_credentials,
        if quota_only {
            AccountAction::ReadQuota
        } else {
            AccountAction::Pool
        },
    )?;
    let mut scoped_login = None;
    let mut group = if let Some(owner) = owner.as_ref() {
        if !quota_only && owner.oauth_client_kind() != OAuthClientKind::Codex {
            validate_pool_account(owner, owner_record.image_pool_enabled)?;
        }
        let identities =
            RouteIdentityReads::new(old_accounts, |record| match record.account.id.as_str() {
                id if id == account_id => Ok(route_identity(record, owner)),
                id if id == connection_id => Ok(route_identity(record, &next_credentials)),
                id => current_route_identity(record, require_grant(id)?),
            });
        // Never bridge groups or use a saved candidate as fresh evidence.
        if let Some(login) = completed
            && login.is_current(old_accounts)
            && login.matches(owner_record, owner, destination, &next_credentials)
            && let Some(group) = login.link(&old_gateway, &identities)?
        {
            scoped_login = Some(login);
            group
        } else {
            identities.associate(&old_gateway, account_id, connection_id)?
        }
    } else {
        select_account_route_group(
            &old_gateway.account_routes,
            account_id,
            connection_id,
            false,
        )
        .map_err(conflict)?
    };
    let reader_kind = next_credentials.oauth_client_kind();
    let owner_kind = owner
        .as_ref()
        .map(StoredCodexCredentials::oauth_client_kind);
    let selected_kind = if quota_only {
        if owner_kind != Some(OAuthClientKind::Siwc) || reader_kind == OAuthClientKind::Siwc {
            return Err(conflict("Choose Excel or Codex for the SIWC quota"));
        }
        group.selected_account_id = account_id.to_owned();
        OAuthClientKind::Siwc
    } else {
        reader_kind
    };
    if !quota_only && selected_kind != OAuthClientKind::Codex {
        validate_pool_account(&next_credentials, destination.image_pool_enabled)?;
    }
    if let Some(owner) = owner.as_ref() {
        let has_notes = |credentials: &StoredCodexCredentials| {
            credentials.password().is_some()
                || credentials.login_notes().email_link.is_some()
                || credentials.totp_secret().is_some()
                || credentials.phone().is_some()
        };
        group.notes_account_id.get_or_insert_with(|| {
            if !has_notes(owner) && has_notes(&next_credentials) {
                connection_id.to_owned()
            } else {
                account_id.to_owned()
            }
        });
    }
    Ok(Some(PreparedAccountRoute {
        expected_groups: old_gateway.account_routes,
        group,
        selected_kind,
        scoped_login,
    }))
}

async fn select_account_route(
    state: &DesktopState,
    account_id: String,
    connection_id: String,
    attach: bool,
    quota_only: bool,
) -> std::result::Result<(), CommandError> {
    if quota_only && (!attach || account_id == connection_id) {
        return Err(conflict("Choose a separate connection for the quota").into());
    }
    let _setup = state.setup_guard().await;
    if account_id == connection_id {
        return Ok(());
    }
    let prepared = {
        let (accounts, gateway) = {
            let store = state.store()?;
            (store.accounts().to_vec(), store.gateway().clone())
        };
        let credentials = CredentialStore::from_backend(NativeSecretBackend);
        prepare_account_route(
            &accounts,
            gateway,
            &account_id,
            &connection_id,
            RouteChange {
                attach,
                quota_only,
                completed: CompletedCardSignIn::take_for(state, &account_id, &connection_id),
            },
            |id| credentials.require(id).map_err(credential_local_error),
        )?
    };
    let Some(PreparedAccountRoute {
        expected_groups,
        group,
        selected_kind,
        scoped_login,
    }) = prepared
    else {
        return Ok(());
    };
    let selected_id = group.selected_account_id.clone();
    let ids = group.account_ids.clone();
    let runtime = state.gateway.runtime().await;
    let _fences = super::fence_runtime_candidates(runtime.as_deref(), &ids, &[]);
    if runtime.as_ref().is_some_and(|runtime| {
        routes_have_active_requests(
            &ids,
            &runtime.active_member_keys(super::current_time_ms(), 0),
        )
    }) {
        return Err(conflict(
            "Wait for active requests to finish before changing the account route",
        )
        .into());
    }
    let (previous_accounts, previous_policy, previous_tasks, previous_cards) = {
        let mut store = state.store()?;
        if store.gateway().account_routes != expected_groups
            || scoped_login.is_some_and(|login| !login.is_current(store.accounts()))
        {
            return Err(conflict("Account connections changed; refresh and try again").into());
        }
        let previous = store.accounts();
        let mut current = previous.to_vec();
        let mut current_gateway = store.gateway().clone();
        select_group_records(
            &mut current,
            &mut current_gateway,
            &account_id,
            selected_kind,
            group,
        )?;
        let mut automations = store.automations().clone();
        let previous_tasks = if quota_only {
            let is_reader = |id: &str| id != selected_id && ids.iter().any(|member| member == id);
            if previous
                .iter()
                .any(|record| record.account.in_pool && is_reader(&record.account.id))
                || automations.tasks.iter().any(|task| {
                    matches!(&task.account_selector, AccountSelector::AccountIds(targets)
                        if targets.iter().any(|id| is_reader(id)))
                })
            {
                return Err(conflict(
                    "Remove the quota connection from the pool and automations before linking it",
                )
                .into());
            }
            None
        } else {
            let destination = current
                .iter()
                .find(|account| account.account.id == selected_id)
                .ok_or_else(|| conflict("Account route was not found"))?;
            let previous_tasks = automations.tasks.clone();
            select_automation_route(&mut automations.tasks, &ids, destination, selected_kind)?;
            Some(previous_tasks)
        };
        let previous_accounts = previous
            .iter()
            .filter(|account| ids.contains(&account.account.id))
            .cloned()
            .collect::<Vec<_>>();
        let previous_policy = store.gateway().pool_routing.clone();
        let previous_cards = store.gateway().account_cards.clone();
        store.replace_account_routes(current, current_gateway, automations)?;
        (
            previous_accounts,
            previous_policy,
            previous_tasks,
            previous_cards,
        )
    };
    super::restart_or_rollback(state, || {
        let mut store = state.store()?;
        let mut current = store.accounts().to_vec();
        restore_route_records(&mut current, &previous_accounts)?;
        let mut gateway = store.gateway().clone();
        gateway.account_routes = expected_groups;
        gateway.account_cards = previous_cards;
        gateway.pool_routing = previous_policy;
        let mut automations = store.automations().clone();
        // Roll back task targets, not newer wake history or consumed reset credits.
        if let Some(tasks) = previous_tasks {
            automations.tasks = tasks;
        }
        store.replace_account_routes(current, gateway, automations)
    })
    .await?;
    Ok(())
}

#[tauri::command]
pub async fn detach_local_account_route(
    account_id: String,
    connection_id: String,
    state: State<'_, DesktopState>,
) -> std::result::Result<(), CommandError> {
    detach_account_route(&state, &account_id, &connection_id).await?;
    Ok(())
}

pub(in crate::local_pool) async fn detach_account_route(
    state: &DesktopState,
    account_id: &str,
    connection_id: &str,
) -> Result<()> {
    let _setup = state.setup_guard().await;
    let runtime = state.gateway.runtime().await;
    let mut store = state.store()?;
    let accounts = store.accounts().to_vec();
    let mut gateway = store.gateway().clone();
    zenith_relay_core::accounts::detach_account_route(
        &mut gateway.account_routes,
        account_id,
        connection_id,
    )
    .map_err(conflict)?;
    let _fence = runtime
        .as_ref()
        .and_then(|runtime| runtime.fence_candidate_dispatch(account_id));
    let automations = store.automations().clone();
    store.replace_account_routes(accounts, gateway, automations)?;
    if let Some(runtime) = runtime.as_deref() {
        sync_account_scheduling_resources(state, runtime, &store)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
