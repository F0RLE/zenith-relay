use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, StoredCodexCredentials, credential_local_error},
        records::validate_pool_account,
    },
    error::{CommandError, ErrorCode, LocalPoolError, Result},
    models::{GatewaySettings, LocalAccountRecord},
    runtime::sync_account_scheduling_resources,
    state::DesktopState,
};
use std::{cell::OnceCell, collections::BTreeMap};
use tauri::State;
use zenith_relay_core::{
    CandidateRuntimeSnapshot, ModelRules,
    accounts::{
        AccountRouteGroup, AccountRouteIdentity, associate_account_route_groups,
        select_account_route_group,
    },
    automations::{AccountSelector, WakeTask},
    providers::chatgpt::{OAuthClientKind, SiwcRegistration},
};

fn conflict(message: &'static str) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Conflict, message)
}

fn route_is_linked(gateway: &GatewaySettings, current: &str, next: &str) -> bool {
    gateway
        .account_route_group(current)
        .is_some_and(|group| group.account_ids.iter().any(|id| id == next))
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
    let email = claims.get("email")?.as_str()?;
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
    let client_kind = credentials.oauth_client_kind();
    AccountRouteIdentity {
        client_kind,
        provider_account_id: if client_kind == OAuthClientKind::Siwc {
            credentials
                .siwc_registration()
                .map(SiwcRegistration::identity_key)
        } else {
            credentials.provider_account_id().map(str::to_owned)
        },
        provider_user_id: credentials.provider_user_id().map(str::to_owned),
        original_login_email: original_login_email(record, credentials),
    }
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
        if client_kind.is_some_and(|requested| requested != kind) {
            return None;
        }
        let group_id = gateway
            .account_route_group(id)
            .and_then(|group| group.account_ids.first())
            .map_or(id, String::as_str);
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
    zenith_relay_core::accounts::management::select_route_records(
        accounts,
        &mut gateway.account_routes,
        &mut gateway.pool_routing,
        current,
        next_kind,
        group,
    )
    .map_err(conflict)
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
        destination.effective_models(),
        &ModelRules::from_allow_deny(&destination.allowed_models, &destination.excluded_models),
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
}

fn prepare_account_route(
    old_accounts: &[LocalAccountRecord],
    old_gateway: GatewaySettings,
    account_id: &str,
    connection_id: &str,
    attach: bool,
    quota_only: bool,
    require_grant: impl Fn(&str) -> Result<StoredCodexCredentials>,
) -> Result<Option<PreparedAccountRoute>> {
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
    let mut group = if let Some(owner) = owner.as_ref() {
        if !quota_only && owner.oauth_client_kind() != OAuthClientKind::Codex {
            validate_pool_account(owner, owner_record.image_pool_enabled)?;
        }
        let identities =
            RouteIdentityReads::new(old_accounts, |record| match record.account.id.as_str() {
                id if id == account_id => Ok(route_identity(record, owner)),
                id if id == connection_id => Ok(route_identity(record, &next_credentials)),
                id => require_grant(id).map(|grant| route_identity(record, &grant)),
            });
        identities.associate(&old_gateway, account_id, connection_id)?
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
            attach,
            quota_only,
            |id| credentials.require(id).map_err(credential_local_error),
        )?
    };
    let Some(PreparedAccountRoute {
        expected_groups,
        group,
        selected_kind,
    }) = prepared
    else {
        return Ok(());
    };
    let selected_id = group.selected_account_id.clone();
    let ids = group.account_ids.clone();
    let runtime = state.gateway.runtime().await;
    let _fences = super::fence_runtime_candidates(runtime.as_deref(), &ids, &[]);
    if runtime.as_ref().is_some_and(|runtime| {
        routes_have_active_requests(&ids, &runtime.candidate_runtime_order())
    }) {
        return Err(conflict(
            "Wait for active requests to finish before changing the account route",
        )
        .into());
    }
    let (previous_accounts, previous_policy, previous_tasks) = {
        let mut store = state.store()?;
        if store.gateway().account_routes != expected_groups {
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
        store.replace_account_routes(current, current_gateway, automations)?;
        (previous_accounts, previous_policy, previous_tasks)
    };
    super::restart_or_rollback(state, || {
        let mut store = state.store()?;
        let mut current = store.accounts().to_vec();
        restore_route_records(&mut current, &previous_accounts)?;
        let mut gateway = store.gateway().clone();
        gateway.account_routes = expected_groups;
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

fn routes_have_active_requests(ids: &[String], candidates: &[CandidateRuntimeSnapshot]) -> bool {
    candidates.iter().any(|candidate| {
        ids.contains(&candidate.candidate_id)
            && (candidate.active_request_count > 0 || candidate.in_flight > 0)
    })
}

#[cfg(test)]
mod tests;
