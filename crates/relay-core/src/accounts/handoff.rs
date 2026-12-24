//! The native account handoff, not the account-file import format.
use super::{
    AccountAuthMode, AccountAuthState, AccountHealthState, AccountIdentity, AccountProxyHint,
    AccountRouteGroup, validate_account_route_groups, validate_account_route_principals,
};
use crate::{
    MAX_MODEL_LIST_LEN, PoolMemberKind, PoolRoutingMember, PoolRoutingPolicy, WireApi,
    quota::{AccountQuotaLimits, AccountQuotaWindow, QuotaSnapshot, Subscription},
    validate_bounded_model_ids,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const MAX_ACCOUNTS: usize = 32;
pub const MAX_BYTES: usize = 3 * 1024 * 1024;
pub const PATH: &str = "/api/hosted/v1/native/account-move";
/// Fetch reserves Sec-* request headers for the user agent.
pub const NATIVE_HEADER: &str = "sec-relay-account-move";
pub const SESSION_COOKIE: &str = "__Host-relay_admin";
pub const INVALID: &str = "account_move_invalid";
pub const CONFLICT: &str = "account_move_conflict";
pub const BUSY: &str = "account_move_busy";
pub const UNSUPPORTED: &str = "account_move_unsupported";
pub const STORAGE: &str = "account_move_storage";
pub const UNAVAILABLE: &str = "account_move_unavailable";
pub const PENDING: &str = "account_move_pending";

/// Resolve each selected card under the host's inventory lock. The limit applies
/// to all connections in the batch, not just the visible cards.
pub fn expand_selection<'a, T, Id: Ord, Group: IntoIterator<Item = Id>>(
    selection: &'a [T],
    resolve: impl Fn(&'a T) -> Option<Group>,
    active: impl Fn(&Id) -> bool,
) -> Result<Vec<Id>, &'static str> {
    if !(1..=MAX_ACCOUNTS).contains(&selection.len()) {
        return Err(INVALID);
    }
    let mut ids = BTreeSet::new();
    for card in selection {
        let before = ids.len();
        for id in resolve(card).ok_or(CONFLICT)? {
            if !active(&id) || !ids.insert(id) {
                return Err(CONFLICT);
            }
        }
        if before == ids.len() {
            return Err(CONFLICT);
        }
    }
    if ids.len() > MAX_ACCOUNTS {
        return Err(INVALID);
    }
    Ok(ids.into_iter().collect())
}

/// Reserved rows must fit on rollback and must not reuse an existing grant.
/// A host may protect more identities than it counts (e.g. Desktop trash).
pub fn check_reservations<'a, R, T: 'a>(
    active: usize,
    limit: usize,
    reserved: &[R],
    protected: impl IntoIterator<Item = &'a T>,
    matches: impl Fn(&R, &T) -> bool,
) -> Result<(), &'static str> {
    if active.checked_add(reserved.len()).is_none_or(|n| n > limit) {
        return Err(CONFLICT);
    }
    if !reserved.is_empty()
        && protected
            .into_iter()
            .any(|row| reserved.iter().any(|item| matches(item, row)))
    {
        return Err(CONFLICT);
    }
    Ok(())
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Selection {
    pub id: Uuid,
    pub revision: Uuid,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    ToServer,
    ToDesktop,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub workspace: Uuid,
    pub operation: Uuid,
    pub action: Action,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Receive { batch: Batch },
    Prepare { selection: Vec<Selection> },
    Finish,
    Cancel,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Parked { batch: Batch },
    Committed,
    Rejected { code: String },
}

/// Binds a receipt to the exact input without retaining the credential bundle.
pub fn fingerprint<T: Serialize>(value: &T) -> Result<[u8; 32], &'static str> {
    let encoded = Zeroizing::new(serde_json::to_vec(value).map_err(|_| INVALID)?);
    Ok(Sha256::digest(&*encoded).into())
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub accounts: Vec<Account>,
    pub routes: Vec<AccountRouteGroup>,
    pub rotation: Vec<PoolRoutingMember>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Account {
    pub id: Uuid,
    pub label: String,
    pub credential: ProtectedText,
    pub proxy: Option<ProtectedText>,
    pub note: Option<ProtectedText>,
    pub imported_proxy_endpoint: Option<String>,
    pub created_at_ms: u64,
    pub authorized_at_ms: u64,
    pub enabled: bool,
    pub in_pool: bool,
    pub draining: bool,
    pub auth: AccountAuthState,
    pub health: AccountHealthState,
    pub last_error: Option<String>,
    pub models: Option<Vec<String>>,
    pub allowed_models: Vec<String>,
    pub excluded_models: Vec<String>,
    pub purchase_cost_micro_usd: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "crate::pricing::AccountSalePricing::is_empty"
    )]
    pub sale_pricing: crate::pricing::AccountSalePricing,
    pub quota: QuotaSnapshot,
    pub quota_limits: AccountQuotaLimits,
    pub subscription: Subscription,
    pub desktop: Option<DesktopSettings>,
}

/// Settings specific to a Desktop connection, retained on Hosted for return.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopSettings {
    pub identity: AccountIdentity,
    pub auth_mode: AccountAuthMode,
    pub provider_family: Option<String>,
    pub wire_api: WireApi,
    pub models: Vec<String>,
    pub image_pool_enabled: bool,
    pub priority: i32,
    pub weight: u32,
    pub tags: BTreeSet<String>,
    pub last_used_at_ms: Option<u64>,
    pub cooldowns: BTreeMap<String, u64>,
    pub consecutive_failures: u32,
    pub sign_in_network: Option<(bool, AccountProxyHint)>,
    pub client_auth_status: Option<String>,
    pub last_client_login_redirect_at_ms: Option<u64>,
}

#[derive(Clone)]
pub struct ProtectedText(Zeroizing<String>);

impl ProtectedText {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Serialize for ProtectedText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.expose())
    }
}

impl<'de> Deserialize<'de> for ProtectedText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

// Compatibility for native callers of the original account-move format.
pub use crate::providers::chatgpt::connector::handoff::identity;

impl Batch {
    pub fn validate(&self) -> Result<(), &'static str> {
        self.check(false)
    }

    /// Resume an already validated, durably reserved transfer, never a new
    /// selection. The local journal pins every byte, including the exact links.
    /// Do not re-adjudicate old links against newer sign-in requirements.
    pub fn validate_reserved(&self, expected: &[u8; 32]) -> Result<(), &'static str> {
        if fingerprint(self)? != *expected {
            return Err(PENDING);
        }
        self.check(true)
    }

    fn check(&self, reserved: bool) -> Result<(), &'static str> {
        if !(1..=MAX_ACCOUNTS).contains(&self.accounts.len())
            || self.routes.len() > self.accounts.len()
            || self.rotation.len() > self.accounts.len()
        {
            return Err(INVALID);
        }
        validate_account_route_groups(&self.routes).map_err(|_| INVALID)?;
        let mut accounts = BTreeMap::new();
        let mut principals = BTreeSet::new();
        for row in &self.accounts {
            if row.id.is_nil()
                || row.label.trim().is_empty()
                || row.label.len() > 1024
                || row.label.chars().any(char::is_control)
                || row
                    .purchase_cost_micro_usd
                    .is_some_and(|v| v > super::MAX_PURCHASE_COST_MICRO_USD)
                || !row.sale_pricing.is_valid()
                || row
                    .note
                    .as_ref()
                    .is_some_and(|note| note.expose().len() > 4096)
                || row
                    .imported_proxy_endpoint
                    .as_deref()
                    .is_some_and(|endpoint| {
                        crate::proxy::parse_proxy_url(endpoint)
                            .ok()
                            .and_then(|u| crate::proxy::proxy_endpoint(&u))
                            .as_deref()
                            != Some(endpoint)
                    })
            {
                return Err(INVALID);
            }
            for window in [AccountQuotaWindow::FiveHours, AccountQuotaWindow::Week] {
                AccountQuotaLimits::default()
                    .set_basis_points(window, row.quota_limits.basis_points(window))
                    .map_err(|_| INVALID)?;
            }
            for models in [
                row.models.as_deref().unwrap_or_default(),
                &row.allowed_models,
                &row.excluded_models,
                row.desktop
                    .as_ref()
                    .map_or(&[], |saved| saved.models.as_slice()),
            ] {
                validate_bounded_model_ids(models, MAX_MODEL_LIST_LEN).map_err(|_| INVALID)?;
            }
            if let Some(proxy) = &row.proxy {
                crate::ProxyConfig::parse(proxy.expose()).map_err(|_| INVALID)?;
            }
            let (principal, identity) = row.route_facts()?;
            if !principals.insert(principal) {
                return Err(CONFLICT);
            }
            if accounts
                .insert(row.id.to_string(), (row, identity))
                .is_some()
            {
                return Err(INVALID);
            }
        }
        for group in &self.routes {
            let mut methods = Vec::new();
            let mut facts = Vec::new();
            for id in &group.account_ids {
                let (row, identity) = accounts.get(id).ok_or(INVALID)?;
                if id != &group.selected_account_id && row.in_pool {
                    return Err(INVALID);
                }
                if methods.contains(&identity.client_kind) {
                    return Err(UNSUPPORTED);
                }
                methods.push(identity.client_kind);
                facts.push(identity);
            }
            if !reserved {
                validate_account_route_principals(&facts).map_err(|_| CONFLICT)?;
            }
        }
        if self.rotation.iter().any(|member| {
            let id = AccountRouteGroup::containing(&self.routes, &member.id)
                .map(|group| {
                    (group.account_ids[0] == member.id)
                        .then_some(group.selected_account_id.as_str())
                })
                .unwrap_or(Some(member.id.as_str()));
            member.kind != PoolMemberKind::Account
                || !id
                    .and_then(|id| accounts.get(id))
                    .is_some_and(|(row, _)| row.in_pool)
        }) || self.rotation.len() != self.accounts.iter().filter(|row| row.in_pool).count()
        {
            return Err(INVALID);
        }
        PoolRoutingPolicy {
            members: self.rotation.clone(),
            ..Default::default()
        }
        .validate_activation()
        .map_err(|_| INVALID)?;
        Ok(())
    }
}

pub fn desktop_id(id: Uuid) -> String {
    format!("account_{}", id.simple())
}

pub fn account_uuid(id: &str) -> Result<Uuid, &'static str> {
    Uuid::parse_str(id.strip_prefix("account_").unwrap_or(id))
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(UNSUPPORTED)
}

pub fn remap_routes(
    routes: &[AccountRouteGroup],
    convert: impl Fn(&str) -> Result<String, &'static str>,
) -> Result<Vec<AccountRouteGroup>, &'static str> {
    routes
        .iter()
        .map(|group| {
            Ok(AccountRouteGroup {
                account_ids: group
                    .account_ids
                    .iter()
                    .map(|id| convert(id))
                    .collect::<Result<_, _>>()?,
                selected_account_id: convert(&group.selected_account_id)?,
                notes_account_id: group
                    .notes_account_id
                    .as_deref()
                    .map(&convert)
                    .transpose()?,
            })
        })
        .collect()
}

/// Return rejected seats to their original positions relative to surviving
/// seats. Do not undo new settings or reorder the seats edited while parked.
pub fn restore_rotation(
    current: &mut PoolRoutingPolicy,
    before: &PoolRoutingPolicy,
    parked_ids: &BTreeSet<&str>,
) {
    let mut next = current.members.len();
    for member in before.members.iter().rev() {
        if member.kind == PoolMemberKind::Account && parked_ids.contains(member.id.as_str()) {
            current.members.insert(next, member.clone());
        } else if let Some(position) = current
            .members
            .iter()
            .position(|row| row.kind == member.kind && row.id == member.id)
        {
            next = position;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_rows_can_outlive_an_active_place_but_not_lose_identity_protection() {
        let check =
            |active, reserved: &[u8]| check_reservations(active, 2, reserved, &[1, 2], u8::eq);
        assert_eq!(check(1, &[3]), Ok(()));
        assert_eq!(check(1, &[2]), Err(CONFLICT));
        assert_eq!(check(2, &[3]), Err(CONFLICT));
        assert_eq!(check(2, &[]), Ok(()));
        assert_eq!(check(3, &[]), Err(CONFLICT));
        assert_eq!(check(usize::MAX, &[3]), Err(CONFLICT));
    }

    #[test]
    fn handoff_limits_count_every_route_and_require_disjoint_live_connections() {
        let expand =
            |cards: &[usize]| expand_selection(cards, |&id| Some([2 * id + 1, 2 * id]), |_| true);
        let cards: Vec<_> = (0..MAX_ACCOUNTS / 2).rev().collect();
        assert_eq!(
            expand(&cards).unwrap(),
            (0..MAX_ACCOUNTS).collect::<Vec<_>>()
        );
        assert_eq!(expand(&[]), Err(INVALID));
        assert_eq!(expand(&[0, 0]), Err(CONFLICT));
        assert_eq!(
            expand(&(0..=MAX_ACCOUNTS / 2).collect::<Vec<_>>()),
            Err(INVALID)
        );
        assert_eq!(
            expand_selection(&[1], |_| None::<[u8; 1]>, |_| true),
            Err(CONFLICT)
        );
        assert_eq!(
            expand_selection(&[1], |_| Some([1, 2]), |&id| id == 1),
            Err(CONFLICT)
        );
    }
}
