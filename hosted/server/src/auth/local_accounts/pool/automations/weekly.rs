use super::{Account, Store, Target, Workspace, now_ms, record, refresh, reset_capable};
use axum::http::HeaderValue;
use std::sync::Arc;
use uuid::Uuid;
use zenith_relay_core::{
    ProxyConfig,
    accounts::{AccountRouteScope, PreparedToken, TOKEN_REFRESH_SKEW_MS},
    automations::{
        reset_policy,
        reset_resources::{self, WeeklyResetMode},
    },
    providers::chatgpt::{
        AccountDeviceIdentity, OAuthClientKind, SUBSCRIPTION_REFRESH_INTERVAL_MS,
        connector::{
            credentials::bearer_authorization,
            reset_credits::{
                self, ResetAuthorization, ResetCreditsError, ResetHttpResponse, workflow::ResetHost,
            },
        },
    },
    quota::{QuotaSpendDeadline, QuotaWindow},
    scheduler::refresh::{RefreshKind, quota_verification_delay, recently_active},
};

pub(super) struct Observation {
    target: Target,
    window: QuotaWindow,
}

pub(super) fn observe(store: &mut Store, target: Target, now: u64) -> Option<Observation> {
    let reader = store
        .active_account(target.id)
        .filter(|row| row.operating.revision == target.revision)?;
    let window = reset_resources::fresh_weekly_observation(&reader.operating.quota, now)?;
    let redemption = (!reset_resources::weekly_reset_window_is_full(window)
        && window.reset_at_ms.is_some_and(|reset| reset > now))
    .then(|| Observation {
        target,
        window: window.clone(),
    });
    // Settle recovery on the current reader, without waiting behind redemptions.
    let id = target.id.to_string();
    if let Some(settled) = store.automations.reset_markers.get(&id).and_then(|marker| {
        reset_resources::resolve_threshold_redemption(marker, &reader.operating.quota, now)
    }) {
        let mut next = store.automations.clone();
        next.reset_markers.insert(id, settled);
        let _ = store.save_automations(next);
    }
    redemption
}

#[derive(Clone, PartialEq, Eq)]
struct Plan {
    member: Uuid,
    member_revision: Uuid,
    marker: String,
    mode: WeeklyResetMode,
}

fn plan(store: &Store, observation: &Observation, now: u64) -> Option<Plan> {
    let reader = store.active_account(observation.target.id)?;
    if reader.operating.revision != observation.target.revision
        || reader.operating.quota.reset_credits_available == Some(0)
        || reset_resources::fresh_weekly_reset_window(&reader.operating.quota, now)?
            != &observation.window
    {
        return None;
    }
    let id = reader.id.to_string();
    let scope = AccountRouteScope::resolve(&store.routes, &id);
    let records: Vec<_> = scope
        .connection_ids()
        .filter_map(|id| store.active_account(Uuid::parse_str(id).ok()?))
        .map(record)
        .collect();
    let projected = records.iter().find(|row| row.id == id)?;
    let selected = reset_resources::reset_member(&store.routes, &records, projected, |row, _| {
        Uuid::parse_str(&row.id)
            .ok()
            .and_then(|id| store.active_account(id))
            .is_some_and(|row| reset_capable(row, now))
    })?;
    let member = store.active_account(Uuid::parse_str(&selected.id).ok()?)?;
    let rules = &store.automations.tasks;
    let markers = &store.automations.reset_markers;
    let mode = reset_resources::weekly_reset_mode(rules, projected, selected)?;
    let window = &observation.window;
    let marker = match mode {
        WeeklyResetMode::Threshold => {
            reset_resources::threshold_window(projected, selected, rules, true, now)?;
            reset_resources::threshold_pending_marker(window.reset_at_ms?)
        }
        WeeklyResetMode::Reserve => {
            if !reset_resources::weekly_reset_window_is_exhausted(window) {
                return None;
            }
            window
                .exhaustion_transition_fingerprint
                .clone()
                .or_else(|| window.exhaustion_transition().map(|edge| edge.fingerprint))?
        }
    };
    if reset_resources::has_pending_confirmation(scope, markers, &records)
        || reset_resources::already_attempted(scope, markers, now)
        || scope
            .connection_ids()
            .any(|id| markers.get(id) == Some(&marker))
    {
        return None;
    }
    Some(Plan {
        member: member.id,
        member_revision: member.operating.revision,
        marker,
        mode,
    })
}

pub(super) async fn evaluate(workspace: &Arc<Workspace>, observation: Observation) {
    let applied = {
        let Ok(store) = workspace.store.lock() else {
            return;
        };
        let Some(plan) = plan(&store, &observation, now_ms()) else {
            return;
        };
        plan
    };
    let host = Redemption {
        workspace,
        observation,
        plan: applied,
    };
    let request_id = Uuid::new_v4().to_string();
    let outcome = reset_credits::workflow::redeem(&host, &request_id).await;
    let marked = workspace.store.lock().ok().is_some_and(|store| {
        store
            .automations
            .reset_markers
            .get(&host.observation.target.id.to_string())
            == Some(&host.plan.marker)
    });
    if outcome == Ok(true) || marked {
        let _ = refresh::request(
            workspace,
            &Target {
                id: host.plan.member,
                revision: host.plan.member_revision,
            },
            host.observation.target,
            RefreshKind::Quota,
        )
        .await;
    }
}

struct Redemption<'a> {
    workspace: &'a Workspace,
    observation: Observation,
    plan: Plan,
}

struct Authorization {
    token: PreparedToken,
    header: HeaderValue,
    provider: String,
    device_identity: AccountDeviceIdentity,
    method: OAuthClientKind,
    proxy: Option<ProxyConfig>,
}

impl Authorization {
    fn request(&self) -> ResetAuthorization<'_> {
        ResetAuthorization {
            client_kind: self.method,
            authorization: &self.header,
            provider_account_id: &self.provider,
            device_identity: self.device_identity.clone(),
            proxy: self.proxy.as_ref(),
        }
    }
}

impl Redemption<'_> {
    fn reader<'a>(&self, store: &'a Store) -> Result<&'a Account, ()> {
        store
            .active_account(self.observation.target.id)
            .filter(|row| row.operating.revision == self.observation.target.revision)
            .ok_or(())
    }
}

impl ResetHost for Redemption<'_> {
    type Authorization = Authorization;
    type Error = ();

    fn validate(&self) -> Result<(), ()> {
        let store = self.workspace.store.lock().map_err(|_| ())?;
        self.reader(&store)?;
        store
            .active_account(self.plan.member)
            .filter(|row| row.operating.revision == self.plan.member_revision)
            .ok_or(())?;
        Ok(())
    }

    fn error(_: ResetCreditsError) {}

    async fn prepare(&self) -> Result<Authorization, ()> {
        let auth = &self.workspace.pool.auth;
        let (method, proxy, grant, device_identity) = {
            let store = self.workspace.store.lock().map_err(|_| ())?;
            let reader = self.reader(&store)?;
            let grant = super::connected_grant(reader, now_ms()).ok_or(())?;
            if !reader.allows_grant(store.auth, &grant, super::super::AccountAction::ReadQuota) {
                return Err(());
            }
            auth.register(reader, &grant).map_err(|_| ())?;
            let device_identity =
                AccountDeviceIdentity::new(store.device_profile_id(&reader.id.to_string()));
            (
                reader.method,
                reader.proxy().map_err(|_| ())?,
                grant,
                device_identity,
            )
        };
        let skew = if grant.refresh_token().is_some() {
            TOKEN_REFRESH_SKEW_MS
        } else {
            0
        };
        let token = auth
            .authority
            .prepare_and_persist_with_revision(
                grant.local_account_id(),
                now_ms(),
                skew,
                auth.refresh.as_ref(),
                auth.persist.as_ref(),
            )
            .await
            .map_err(|_| ())?;
        let header = bearer_authorization(token.tokens.access_token()).map_err(|_| ())?;
        Ok(Authorization {
            token,
            header,
            provider: grant.provider_account_id().ok_or(())?.to_owned(),
            device_identity,
            method,
            proxy,
        })
    }

    async fn recover(&self, rejected: &Authorization) -> Result<Authorization, ()> {
        let auth = &self.workspace.pool.auth;
        let binding = {
            let store = self.workspace.store.lock().map_err(|_| ())?;
            self.reader(&store)?.operating.binding.to_string()
        };
        auth.authority
            .invalidate_access_revision_and_persist(
                &binding,
                rejected.token.dispatch_revision(),
                now_ms(),
                auth.persist.as_ref(),
            )
            .await
            .map_err(|_| ())?;
        self.prepare().await
    }

    async fn balance(&self, authorization: &Authorization) -> Result<ResetHttpResponse, ()> {
        let _reader = self
            .workspace
            .pool
            .auth
            .host
            .lock_account(self.observation.target.id)
            .await;
        self.validate()?;
        if authorization.token.dispatch_revision().guard().is_none() {
            return Err(());
        }
        reset_credits::get_reset_credits(&authorization.request())
            .await
            .map_err(Self::error)
    }

    fn clear_rejected(&self) -> Result<(), ()> {
        let mut store = self.workspace.store.lock().map_err(|_| ())?;
        self.reader(&store)?;
        let id = self.observation.target.id.to_string();
        if store.automations.reset_markers.get(&id) == Some(&self.plan.marker) {
            let mut next = store.automations.clone();
            next.reset_markers.remove(&id);
            store.save_automations(next).map_err(|_| ())?;
        }
        Ok(())
    }

    async fn dispatch(
        &self,
        authorization: &Authorization,
        request: &str,
        expiry: Option<u64>,
    ) -> Result<Option<ResetHttpResponse>, ()> {
        let auth = &self.workspace.pool.auth.host;
        let _reader = auth.lock_account(self.observation.target.id).await;
        let _member = if self.plan.member != self.observation.target.id {
            let Some(guard) = auth.try_lock_account(self.plan.member) else {
                return Ok(None);
            };
            Some(guard)
        } else {
            None
        };
        {
            let now = now_ms();
            let mut store = self.workspace.store.lock().map_err(|_| ())?;
            if plan(&store, &self.observation, now).as_ref() != Some(&self.plan)
                || expiry.is_some_and(|at| at <= now)
            {
                return Ok(None);
            }
            if self.plan.mode == WeeklyResetMode::Reserve {
                let reader = self.reader(&store)?;
                let member = store.active_account(self.plan.member).ok_or(())?;
                let deadline = QuotaSpendDeadline::from_subscription(
                    &reader.operating.subscription,
                    now,
                    SUBSCRIPTION_REFRESH_INTERVAL_MS,
                );
                let runtime = self.workspace.pool.runtime();
                let active = recently_active(super::last_used(&runtime, member), now);
                let cadence = RefreshKind::Quota
                    .interval_ms(active)
                    .expect("quota has periodic refresh");
                let next =
                    quota_verification_delay(&reader.id.to_string(), &reader.operating.quota, now)
                        .map_or(cadence, |delay| delay.min(cadence));
                if !reset_policy::should_redeem(
                    runtime.ordinary_quota_alternative_available(
                        &member.operating.binding.to_string(),
                        now,
                    ),
                    self.observation.window.reset_at_ms,
                    expiry,
                    deadline,
                    now.saturating_add(next),
                    now,
                ) {
                    return Ok(None);
                }
            }
            let Some(_token) = authorization.token.dispatch_revision().guard() else {
                return Ok(None);
            };
            let mut next = store.automations.clone();
            next.reset_markers.insert(
                self.observation.target.id.to_string(),
                self.plan.marker.clone(),
            );
            store.save_automations(next).map_err(|_| ())?;
        }
        reset_credits::post_reset_credit(&authorization.request(), request)
            .await
            .map(Some)
            .map_err(Self::error)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{quota_window, task};
    use super::*;
    use crate::auth::local_accounts::{pool::tests::native_account, store::fixture_store};
    use zenith_relay_core::{automations::WakeTrigger, quota::QuotaWindowKind};

    #[test]
    fn weekly_credit_requires_current_eligible_quota_and_is_fenced_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let now = now_ms();
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "fixture",
            "http://fixture.test:8080",
        );
        row.operating.in_pool = true;
        row.operating.quota.secondary = Some(quota_window(QuotaWindowKind::Secondary, 15.0, now));
        let target = Target::from(&row);
        store
            .automations
            .tasks
            .push(task(now, row.id, WakeTrigger::Weekly, Some(1000)));
        store.accounts.push(row);
        let observation = observe(&mut store, target, now).unwrap();
        assert!(plan(&store, &observation, now).is_none());

        store.automations.tasks[0].weekly_reset_remaining_basis_points = Some(1500);
        let attempt = plan(&store, &observation, now).unwrap();
        assert_eq!(attempt.mode, WeeklyResetMode::Threshold);
        let key = observation.target.id.to_string();
        let mut next = store.automations.clone();
        next.reset_markers.insert(key.clone(), attempt.marker);
        store.save_automations(next).unwrap();
        drop(store);

        let mut restored = fixture_store(root.path());
        assert!(plan(&restored, &observation, now).is_none());
        let deadline = observation.window.reset_at_ms.unwrap();
        restored
            .automations
            .reset_markers
            .insert(key, format!("weekly-threshold:{deadline}"));
        assert!(plan(&restored, &observation, now).is_none());

        restored.automations.reset_markers.clear();
        restored.accounts[0]
            .operating
            .quota
            .secondary
            .as_mut()
            .unwrap()
            .observed_at_ms += 1;
        assert!(plan(&restored, &observation, now + 1).is_none());
    }

    #[test]
    fn full_weekly_quota_confirms_only_the_current_reader_without_a_reset_date() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let now = now_ms();
        let deadline = now + 60_000;
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "fixture",
            "http://fixture.test:8080",
        );
        row.operating.in_pool = true;
        let target = Target::from(&row);
        let key = row.id.to_string();
        let mut next = store.automations.clone();
        let pending = reset_resources::threshold_pending_marker(deadline);
        next.reset_markers.insert(key.clone(), pending.clone());
        store.save_automations(next).unwrap();
        let mut window = quota_window(QuotaWindowKind::Secondary, 99.99, now);
        window.reset_at_ms = None;
        row.operating.quota.secondary = Some(window);
        store.accounts.push(row);
        assert!(observe(&mut store, target, now).is_none());
        assert_eq!(store.automations.reset_markers[&key], pending);

        let window = store.accounts[0]
            .operating
            .quota
            .secondary
            .as_mut()
            .unwrap();
        window.available_basis_points = Some(10_000);
        window.explicitly_full = None;
        let stale = now + zenith_relay_core::QUOTA_STALE_AFTER_MS + 1;
        assert!(observe(&mut store, target, stale).is_none());
        let obsolete = Target {
            revision: Uuid::new_v4(),
            ..target
        };
        assert!(observe(&mut store, obsolete, now).is_none());
        assert_eq!(store.automations.reset_markers[&key], pending);

        assert!(observe(&mut store, target, now).is_none());
        drop(store);
        let restored = fixture_store(root.path());
        assert_eq!(
            restored.automations.reset_markers[&key],
            format!("weekly-threshold:{deadline}")
        );
    }

    #[test]
    fn threshold_rearms_only_after_the_original_reader_proves_a_new_week() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let now = now_ms();
        let old_deadline = now - 60_000;
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "fixture",
            "http://fixture.test:8080",
        );
        row.operating.in_pool = true;
        let target = Target::from(&row);
        let key = row.id.to_string();
        let mut window = quota_window(QuotaWindowKind::Secondary, 15.0, now);
        let next_deadline = window.reset_at_ms;
        window.reset_at_ms = Some(now + 60_000);
        row.operating.quota.secondary = Some(window);
        store.accounts.push(row);
        let mut next = store.automations.clone();
        next.tasks
            .push(task(now, target.id, WakeTrigger::Weekly, Some(1500)));
        let pending = reset_resources::threshold_pending_marker(old_deadline);
        next.reset_markers.insert(key.clone(), pending.clone());
        store.save_automations(next).unwrap();
        drop(store);

        let mut restored = fixture_store(root.path());
        let overlapping = observe(&mut restored, target, now).unwrap();
        assert_eq!(restored.automations.reset_markers[&key], pending);
        assert!(plan(&restored, &overlapping, now).is_none());

        restored.accounts[0]
            .operating
            .quota
            .secondary
            .as_mut()
            .unwrap()
            .reset_at_ms = next_deadline;
        let current = observe(&mut restored, target, now).unwrap();
        assert!(plan(&restored, &current, now).is_some());
        drop(restored);
        let restored = fixture_store(root.path());
        assert_eq!(
            restored.automations.reset_markers[&key],
            format!("weekly-threshold:{old_deadline}")
        );
    }
}
