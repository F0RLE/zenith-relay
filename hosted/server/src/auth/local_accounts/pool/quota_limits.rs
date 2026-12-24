use super::{
    Account, QUOTA_STALE_AFTER_MS, Target, Workspace, can_admit, changed, find, health, http,
    invalid, now_ms, resources, selected_account, storage_error,
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zenith_relay_core::{
    providers::connectors::AccountMethod,
    quota::{
        AccountQuotaEvidence, AccountQuotaLimitControl, AccountQuotaLimitUpdateError,
        AccountQuotaWindow, LinkedAccountQuotaEvidence, QuotaEditPolicy,
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::auth::local_accounts) struct Update {
    revision: Uuid,
    window: AccountQuotaWindow,
    basis_points: u16,
    expected_basis_points: u16,
    expected_quota_source: Option<Uuid>,
}

#[derive(Serialize)]
struct Source {
    id: String,
    method: AccountMethod,
}

#[derive(Serialize)]
pub(in crate::auth::local_accounts) struct Controls {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    quota_limit_controls: Vec<AccountQuotaLimitControl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_limit_source: Option<Source>,
}

fn resolve_evidence<'a>(
    row: &Account,
    readers: impl Iterator<Item = &'a Account>,
    now: u64,
) -> (AccountQuotaEvidence, Option<LinkedAccountQuotaEvidence>) {
    AccountQuotaEvidence::from_snapshot(&row.operating.quota).resolve_for_limits(
        resources::linked_quota_sources(row, readers, now)
            .filter_map(|reader| reader.limit_evidence()),
        now,
        QUOTA_STALE_AFTER_MS,
    )
}

fn can_set(row: &Account, now: u64) -> bool {
    health(row).is_eligible() && row.operating.quota.error.is_none() && can_admit(row, now)
}

pub(in crate::auth::local_accounts) fn controls<'a>(
    row: &Account,
    mut readers: impl Iterator<Item = &'a Account> + Clone,
    now: u64,
) -> Controls {
    let (evidence, source) = resolve_evidence(row, readers.clone(), now);
    let controls = row.operating.quota_limits.controls(
        evidence,
        !evidence.is_empty() && can_set(row, now),
        now,
        QUOTA_STALE_AFTER_MS,
    );
    // A reader's authority is not its identity. Keep the same binding that
    // the administrator must present when saving the cap.
    let source = source.filter(|_| !controls.is_empty()).and_then(|source| {
        let binding = Uuid::parse_str(&source.source_account_id).ok()?;
        let reader = readers.find(|row| row.operating.binding == binding)?;
        Some(Source {
            id: source.source_account_id,
            method: reader.method.into(),
        })
    });
    Controls {
        quota_limit_controls: controls,
        quota_limit_source: source,
    }
}

pub(super) fn apply(workspace: &Workspace, id: Uuid, input: Update) -> http::ResponseResult<()> {
    let mut store = workspace.store.lock().map_err(|_| storage_error())?;
    let target = Target {
        id,
        revision: input.revision,
    };
    let row = selected_account(&store, &target)?;
    let Some(limits) = row
        .operating
        .quota_limits
        .checked_update(
            input.window,
            input.expected_basis_points,
            input.basis_points,
        )
        .map_err(|error| match error {
            AccountQuotaLimitUpdateError::Changed => changed(),
            AccountQuotaLimitUpdateError::Invalid(_) => invalid(),
        })?
    else {
        return Ok(());
    };
    if QuotaEditPolicy::RequireFreshEvidence.needs_confirmation(
        input.expected_basis_points,
        input.basis_points,
        input.expected_quota_source.is_some(),
    ) {
        let now = now_ms();
        let readers = store
            .route_ids(id)
            .filter_map(|id| store.active_account(id));
        let expected_source = input.expected_quota_source.map(|id| id.to_string());
        let (evidence, source) = resolve_evidence(row, readers, now);
        if !can_set(row, now)
            || evidence
                .confirmed_until(input.window, now, QUOTA_STALE_AFTER_MS)
                .is_none()
        {
            return Err(http::error(
                StatusCode::CONFLICT,
                "local_account_quota_unconfirmed",
                "Refresh account quota before setting a limit.",
            )
            .into());
        }
        if source.map(|source| source.source_account_id) != expected_source {
            return Err(changed().into());
        }
    }
    let mut next = store.accounts.clone();
    find(&mut next, &target)?.operating.quota_limits = limits;
    workspace.pool.commit(&mut store, next, &[id], false)
}

#[cfg(test)]
mod tests;
