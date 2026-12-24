use crate::{PoolMemberKind, PoolRoutingPolicy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

// Bound retained registration history and pairwise identity validation.
pub(super) const MAX_ROUTE_CONNECTIONS: usize = 32;
const MISSING_ROUTE_IDS: &str = "A sign-in did not provide a shared workspace and user ID. Keep the connections separate until both IDs can be verified.";

/// A route switch transfers an existing membership, never a new admission.
/// The connector decides which methods can inherit it and which identities
/// are scoped to a registration rather than to the provider workspace.
pub trait AccountRouteMethod: Copy + Eq {
    fn issuer(self) -> &'static str;
    fn pairwise(self) -> bool;
    fn inherits_membership(self) -> bool;
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRouteGroup {
    pub account_ids: Vec<String>,
    pub selected_account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_account_id: Option<String>,
}

impl AccountRouteGroup {
    pub fn contains(&self, account_id: &str) -> bool {
        self.account_ids.iter().any(|id| id == account_id)
    }

    pub fn containing<'a>(groups: &'a [Self], account_id: &str) -> Option<&'a Self> {
        groups.iter().find(|group| group.contains(account_id))
    }

    pub fn retarget_pool_routing(
        &self,
        policy: &mut PoolRoutingPolicy,
        previous: &str,
        next_kind: impl AccountRouteMethod,
    ) {
        policy.members.retain(|member| {
            member.kind != PoolMemberKind::Account
                || !self.contains(&member.id)
                || (member.id == previous && next_kind.inherits_membership())
        });
        for member in &mut policy.members {
            if member.kind == PoolMemberKind::Account && member.id == previous {
                member.id.clone_from(&self.selected_account_id);
            }
        }
    }
}

/// The saved group containing a connection, or the connection on its own.
#[derive(Clone, Copy)]
pub enum AccountRouteScope<'a> {
    Standalone(&'a str),
    Linked(&'a AccountRouteGroup),
}

impl<'a> AccountRouteScope<'a> {
    pub fn resolve(groups: &'a [AccountRouteGroup], account_id: &'a str) -> Self {
        AccountRouteGroup::containing(groups, account_id)
            .map_or(Self::Standalone(account_id), Self::Linked)
    }

    pub fn selected_id(self) -> &'a str {
        match self {
            Self::Standalone(id) => id,
            Self::Linked(group) => &group.selected_account_id,
        }
    }

    pub fn contains(self, id: &str) -> bool {
        match self {
            Self::Standalone(account_id) => account_id == id,
            Self::Linked(group) => group.contains(id),
        }
    }

    /// Keep transport and browser identity with the card, independently of
    /// which of its separately authorized methods is currently selected.
    /// Group construction retains the original connection first.
    pub fn device_profile_id(self) -> &'a str {
        match self {
            Self::Standalone(id) => id,
            Self::Linked(group) => group
                .account_ids
                .first()
                .map(String::as_str)
                .expect("validated account route group has a device profile owner"),
        }
    }

    pub fn connection_ids(self) -> impl Iterator<Item = &'a str> {
        let (linked, standalone) = match self {
            Self::Standalone(id) => (&[][..], Some(id)),
            Self::Linked(group) => (group.account_ids.as_slice(), None),
        };
        linked.iter().map(String::as_str).chain(standalone)
    }
}

/// Facts from protected grants, not editable login notes or entitlement evidence.
pub struct AccountRouteIdentity<M> {
    pub client_kind: M,
    /// A native workspace ID or a scoped registration identity key.
    pub provider_account_id: Option<String>,
    pub provider_user_id: Option<String>,
    /// The caller must pin this email to the saved sign-in identity.
    pub original_login_email: Option<String>,
    // Only explicit cross-client claims can establish workspace ownership.
    pub(crate) hints: RouteHints,
}

#[derive(Default)]
pub(crate) struct RouteHints {
    pub has_issuer: bool,
    pub email_verified: bool,
    pub workspace: Option<String>,
    pub subject: Option<String>,
    pub conflict: bool,
}

impl<M: AccountRouteMethod> AccountRouteIdentity<M> {
    pub fn same_owner(&self, other: &Self) -> bool {
        self.client_kind != other.client_kind && self.same_principal(other)
    }

    pub fn same_connection(&self, replacement: &Self) -> bool {
        self.client_kind == replacement.client_kind && self.same_principal(replacement)
    }

    fn shared_ids(&self) -> (Option<&str>, Option<&str>) {
        if self.client_kind.pairwise() {
            (
                self.hints.workspace.as_deref(),
                self.hints.subject.as_deref(),
            )
        } else {
            (
                self.provider_account_id.as_deref(),
                self.provider_user_id.as_deref(),
            )
        }
    }

    fn same_principal(&self, other: &Self) -> bool {
        self.check_principal(other).is_ok()
    }

    fn same_login(&self, other: &Self) -> bool {
        self.original_login_email
            .as_deref()
            .zip(other.original_login_email.as_deref())
            .is_some_and(|(left, right)| {
                !left.trim().is_empty() && left.trim().eq_ignore_ascii_case(right.trim())
            })
    }

    /// A registration may omit cross-client IDs. Only the host that just
    /// completed a native sign-in from this exact card may use this result.
    /// It never authorizes saved-candidate matching or workspace inheritance.
    pub fn matches_scoped_card_login(&self, reader: &Self) -> bool {
        let (Some(workspace), Some(user)) = reader.shared_ids() else {
            return false;
        };
        self.client_kind.pairwise()
            && !reader.client_kind.pairwise()
            && !workspace.trim().is_empty()
            && !user.trim().is_empty()
            && self.hints.has_issuer
            && reader.hints.has_issuer
            && self.hints.email_verified
            && reader.hints.email_verified
            && self.same_login(reader)
            && matches!(self.compare_shared_ids(reader), Ok(false))
    }

    /// Missing evidence is distinct from a disagreement, even on one field.
    fn compare_shared_ids(&self, other: &Self) -> Result<bool, &'static str> {
        if self.client_kind.issuer() != other.client_kind.issuer()
            || self.hints.conflict
            || other.hints.conflict
        {
            return Err(
                "Sign-in identity data is invalid or inconsistent. Sign in again on the original card.",
            );
        }
        let (workspace, subject) = self.shared_ids();
        let (other_workspace, other_subject) = other.shared_ids();
        if workspace.zip(other_workspace).is_some_and(|(a, b)| a != b) {
            return Err("The workspaces differ. Select the original workspace during sign-in.");
        }
        if subject.zip(other_subject).is_some_and(|(a, b)| a != b) {
            return Err("The user IDs differ. Sign in with the original account.");
        }
        Ok(workspace
            .zip(other_workspace)
            .is_some_and(|(id, _)| !id.trim().is_empty())
            && subject
                .zip(other_subject)
                .is_some_and(|(id, _)| !id.trim().is_empty()))
    }

    fn check_principal(&self, other: &Self) -> Result<(), &'static str> {
        let complete = self.compare_shared_ids(other)?;
        let same_ids = self
            .provider_account_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
            && self.provider_account_id == other.provider_account_id
            && self
                .provider_user_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
            && self.provider_user_id == other.provider_user_id;
        match (self.client_kind.pairwise(), other.client_kind.pairwise()) {
            (false, false) => return same_ids.then_some(()).ok_or(MISSING_ROUTE_IDS),
            (true, true) if self.client_kind == other.client_kind && same_ids => return Ok(()),
            _ => {}
        }
        // A matching login cannot distinguish two workspaces, even when
        // there is only one possible match in the current inventory.
        if !complete {
            return Err(MISSING_ROUTE_IDS);
        }
        self.same_login(other)
            .then_some(())
            .ok_or("Could not match the original sign-in emails. Sign in again on the original account card before linking.")
    }
}

pub fn validate_account_route_connection<M: AccountRouteMethod>(
    connections: impl IntoIterator<Item = AccountRouteIdentity<M>>,
    candidate: &AccountRouteIdentity<M>,
) -> Result<(), &'static str> {
    for existing in connections {
        if existing.client_kind == candidate.client_kind {
            return Err("This account already has a connection of this type");
        }
        existing.check_principal(candidate)?;
    }
    Ok(())
}

pub fn validate_account_route_groups(groups: &[AccountRouteGroup]) -> Result<(), &'static str> {
    let mut route_accounts = BTreeSet::new();
    for group in groups {
        if !(2..=MAX_ROUTE_CONNECTIONS).contains(&group.account_ids.len())
            || !group.contains(&group.selected_account_id)
            || group
                .notes_account_id
                .as_ref()
                .is_some_and(|id| !group.contains(id))
            || group
                .account_ids
                .iter()
                .any(|id| id.is_empty() || !route_accounts.insert(id))
        {
            return Err(
                "account route groups must contain distinct connections and one selected route",
            );
        }
    }
    Ok(())
}

fn selected_group_for_edit<'a>(
    groups: &'a [AccountRouteGroup],
    current: &str,
) -> Result<Option<&'a AccountRouteGroup>, &'static str> {
    let existing = AccountRouteGroup::containing(groups, current);
    if existing.is_some_and(|group| group.selected_account_id != current) {
        return Err("The selected account route changed; refresh and try again");
    }
    Ok(existing)
}

/// Build a read-only route selection plan; pool admission is separate.
pub fn select_account_route_group(
    groups: &[AccountRouteGroup],
    current: &str,
    next: &str,
    attach: bool,
) -> Result<AccountRouteGroup, &'static str> {
    let existing = selected_group_for_edit(groups, current)?;
    let mut group = existing.cloned().unwrap_or_else(|| AccountRouteGroup {
        account_ids: vec![current.into()],
        selected_account_id: current.into(),
        notes_account_id: None,
    });
    if attach {
        if next == current || AccountRouteGroup::containing(groups, next).is_some() {
            return Err("This connection is already associated with an account");
        }
        group.account_ids.push(next.into());
    } else if !group.contains(next) {
        return Err("This route does not belong to the selected account");
    }
    group.selected_account_id = next.into();
    Ok(group)
}

/// A single, host-only completion. The host takes it out of its pending set
/// before calling `link`, or builds and consumes it in one locked commit.
/// It is never a serialized request, a saved match or a transfer credential.
pub struct FreshCardLogin<'a, V> {
    pub source: (&'a str, V),
    pub destination: (&'a str, V),
    pub completed: Instant,
}

impl<V: Eq> FreshCardLogin<'_, V> {
    pub const LIFETIME: Duration = Duration::from_secs(60);

    /// Only the just-authorized standalone pair can use the scoped rule.
    /// All other cases still go through ordinary strict group association.
    pub fn link<M: AccountRouteMethod>(
        self,
        groups: &[AccountRouteGroup],
        source: (&str, V, &AccountRouteIdentity<M>),
        destination: (&str, V, &AccountRouteIdentity<M>),
    ) -> Option<AccountRouteGroup> {
        if Instant::now().checked_duration_since(self.completed)? >= Self::LIFETIME
            || self.source != (source.0, source.1)
            || self.destination != (destination.0, destination.1)
            || source.0.is_empty()
            || destination.0.is_empty()
            || AccountRouteGroup::containing(groups, source.0).is_some()
            || AccountRouteGroup::containing(groups, destination.0).is_some()
            || !source.2.matches_scoped_card_login(destination.2)
        {
            return None;
        }
        select_account_route_group(groups, source.0, destination.0, true).ok()
    }
}

/// An explicit association can join saved grants only after every member's
/// protected principal/workspace facts have been checked, including duplicate clients.
pub fn associate_account_route_groups<'a, E, M: AccountRouteMethod + 'a>(
    groups: &[AccountRouteGroup],
    current: &str,
    next: &str,
    mut read_identity: impl FnMut(&str) -> Result<&'a AccountRouteIdentity<M>, E>,
    route_error: impl Fn(&'static str) -> E,
) -> Result<AccountRouteGroup, E> {
    let source = selected_group_for_edit(groups, current).map_err(&route_error)?;
    let destination = AccountRouteGroup::containing(groups, next);
    let members = |group: Option<&AccountRouteGroup>, fallback: &str| {
        group.map_or_else(
            || vec![fallback.to_owned()],
            |group| group.account_ids.clone(),
        )
    };
    // Retain an existing group's stable identity when joining a standalone duplicate.
    let mut account_ids = members(source.or(destination), current);
    for id in members(destination, next)
        .into_iter()
        .chain([current.to_owned()])
    {
        if !account_ids.contains(&id) {
            account_ids.push(id);
        }
    }
    let facts = account_ids
        .iter()
        .map(|id| read_identity(id))
        .collect::<Result<Vec<_>, _>>()?;
    validate_account_route_principals(&facts).map_err(&route_error)?;
    let group = AccountRouteGroup {
        account_ids,
        selected_account_id: next.to_owned(),
        notes_account_id: source
            .and_then(|group| group.notes_account_id.clone())
            .or_else(|| destination.and_then(|group| group.notes_account_id.clone())),
    };
    validate_account_route_groups(std::slice::from_ref(&group)).map_err(route_error)?;
    Ok(group)
}

pub fn validate_account_route_principals<M: AccountRouteMethod>(
    facts: &[&AccountRouteIdentity<M>],
) -> Result<(), &'static str> {
    for (index, left) in facts.iter().enumerate() {
        for right in &facts[index + 1..] {
            left.check_principal(right)?;
        }
    }
    Ok(())
}

pub fn detach_account_route(
    groups: &mut Vec<AccountRouteGroup>,
    account_id: &str,
    connection_id: &str,
) -> Result<(), &'static str> {
    let group = groups
        .iter_mut()
        .find(|group| group.selected_account_id == account_id && group.contains(connection_id))
        .ok_or("Account route was not found")?;
    if group.selected_account_id == connection_id {
        return Err("Select another route before detaching this connection");
    }
    group.account_ids.retain(|id| id != connection_id);
    if group.notes_account_id.as_deref() == Some(connection_id) {
        group.notes_account_id = None;
    }
    groups.retain(|group| group.account_ids.len() > 1);
    Ok(())
}

#[cfg(test)]
mod tests;
