use super::{
    Store, Target, Workspace, economics::Economics, find, now_ms, refresh, supports_native_quota,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use uuid::Uuid;
use zenith_relay_core::{
    UsageEvent,
    accounts::{
        AccountAccessState, AccountAuthState, AccountUsageObservation, AccountUsageState,
        TokenDispatchRevision, reduce_account_usage,
    },
    error_codes, normalize_error_code,
    providers::chatgpt::connector::monitoring::QuotaRefreshHint,
    quota::QuotaSnapshot,
};

const QUEUE_CAPACITY: usize = 128;

pub(super) struct Observer {
    economics: Arc<Economics>,
    send: mpsc::Sender<Observation>,
    receive: Mutex<Option<mpsc::Receiver<Observation>>>,
}

impl Observer {
    pub(super) fn new(economics: Arc<Economics>) -> Self {
        let (send, receive) = mpsc::channel(QUEUE_CAPACITY);
        Self {
            economics,
            send,
            receive: Mutex::new(Some(receive)),
        }
    }

    pub(super) fn callback(
        &self,
        bindings: &BTreeMap<Uuid, (Uuid, Uuid)>,
    ) -> Arc<dyn Fn(UsageEvent) + Send + Sync> {
        let targets: HashMap<_, _> = bindings
            .iter()
            .map(|(id, (binding, revision))| {
                (
                    binding.to_string(),
                    (
                        Target {
                            id: *id,
                            revision: *revision,
                        },
                        *binding,
                    ),
                )
            })
            .collect();
        let send = self.send.clone();
        let economics = self.economics.clone();
        Arc::new(move |mut event| {
            let Some(&(target, binding)) = event.account_id.as_ref().and_then(|id| targets.get(id))
            else {
                return;
            };
            if event.is_request_completion() {
                return;
            }
            economics.observe(target.id, binding, &event);
            let affects_account = event.affects_account_state();
            let natural_use = event.is_natural_account_use();
            if !(event.success || affects_account || event.quota_snapshot.is_some()) {
                return;
            }
            let Some(revision) = event.account_token_revision.take() else {
                return;
            };
            // Never queue request history, upstream bodies or headers for the card.
            let _ = send.try_send(Observation {
                target,
                revision,
                affects_account,
                natural_use,
                success: event.success,
                status: event.http_status,
                code: event
                    .error_category
                    .as_deref()
                    .and_then(normalize_error_code),
                quota: event.quota_snapshot.take(),
                retry_at_ms: event.retry_at_ms,
                at: now_ms(),
            });
        })
    }

    pub(super) fn start(&self, workspace: &Arc<Workspace>) {
        let Some(mut receive) = zenith_relay_core::poison::mutex(&self.receive).take() else {
            return;
        };
        let workspace = Arc::downgrade(workspace);
        tokio::spawn(async move {
            while let Some(observation) = receive.recv().await {
                let Some(workspace) = workspace.upgrade() else {
                    break;
                };
                let _locks = workspace.pool.lock_observation(observation.target.id).await;
                if let Ok(mut store) = workspace.store.lock() {
                    observation.apply(&workspace, &mut store);
                }
            }
        });
    }
}

struct Observation {
    target: Target,
    revision: TokenDispatchRevision,
    affects_account: bool,
    natural_use: bool,
    success: bool,
    status: u16,
    code: Option<String>,
    quota: Option<QuotaSnapshot>,
    retry_at_ms: Option<u64>,
    at: u64,
}

impl Observation {
    fn apply(self, workspace: &Workspace, store: &mut Store) {
        let Ok(row) = super::account_for_target(&store.accounts, &self.target) else {
            return;
        };
        if !row.operating.in_pool {
            return;
        }
        let native = supports_native_quota(row.method);
        // A SIWC admission failure is not evidence of a spent plan or a revoked grant.
        let affects_account = native && self.affects_account;
        let op = &row.operating;
        if self.quota.is_none()
            && !(self.natural_use || affects_account || self.success && op.last_error.is_some())
        {
            return;
        }
        let uses_credentials = affects_account && self.status == 401
            || self.success && op.auth == AccountAuthState::Error;
        let refreshable = uses_credentials
            .then(|| {
                row.stored_credential()
                    .map(|grant| grant.refresh_token().is_some())
            })
            .flatten();
        let access = (affects_account && self.status == 401).then(|| {
            refreshable.map_or(AccountAccessState::Failed, |refreshable| {
                if refreshable {
                    AccountAccessState::Refreshable
                } else {
                    AccountAccessState::AccessOnly
                }
            })
        });
        let successful_auth = refreshable.map(|refreshable| {
            if refreshable {
                AccountAuthState::Active
            } else {
                AccountAuthState::DegradedAccessOnly
            }
        });
        let update = reduce_account_usage(
            AccountUsageState {
                auth_state: op.auth,
                health: op.health,
                last_error_code: op.last_error.clone(),
                last_used_at_ms: None,
            },
            AccountUsageObservation {
                success: self.success,
                http_status: self.status,
                error_category: self.code.as_deref(),
                affects_account,
            },
            self.at,
            access,
            successful_auth,
        );
        let mut quota = op.quota.clone();
        if native {
            if let Some(snapshot) = &self.quota {
                quota.merge_observation(snapshot);
            } else if affects_account
                && self.code.as_deref() == Some(error_codes::UPSTREAM_QUOTA_EXHAUSTED)
            {
                quota.note_reported_window_exhaustion(self.at);
            }
        }
        let quota_changed = quota != op.quota;
        let hint = native.then(|| {
            QuotaRefreshHint::from_usage(
                &self.target.id.to_string(),
                &op.quota,
                &quota,
                &op.subscription,
                self.quota.as_ref().filter(|_| self.success),
                self.at,
            )
        });
        if update.state.health != op.health
            || update.state.auth_state != op.auth
            || update.state.last_error_code != op.last_error
            || quota_changed
        {
            let mut next = store.accounts.clone();
            let Ok(row) = find(&mut next, &self.target) else {
                return;
            };
            row.operating.health = update.state.health;
            row.operating.auth = update.state.auth_state;
            row.operating.last_error = update.state.last_error_code;
            row.operating.quota = quota;
            if workspace
                .pool
                .commit_observation(store, next, self.target.id, &self.revision)
                .is_err()
            {
                return;
            }
        } else if self.revision.guard().is_none() {
            return;
        }
        if self.natural_use && self.revision.guard().is_some() {
            super::automations::natural_use(store, self.target, self.at);
        }
        if let Some(hint) = hint {
            hint.schedule(
                &workspace.pool.refresh,
                &refresh::identity(self.target.revision),
                update.refresh_quota,
                self.retry_at_ms
                    .filter(|_| self.status == 429)
                    .map(|at| at.saturating_sub(now_ms())),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::local_accounts::pool::{OAuthClientKind, Pool, tests::native_account};
    use crate::auth::local_accounts::store::fixture_store;
    use zenith_relay_core::{WireApi, accounts::AccountHealthState};

    fn rejection(id: &str, revision: TokenDispatchRevision, code: &str) -> UsageEvent {
        UsageEvent {
            request_id: "synthetic-request".into(),
            attempt: 0,
            local_key_id: "synthetic-key".into(),
            source_id: id.into(),
            candidate_id: Some(id.into()),
            account_id: Some(id.into()),
            account_token_generation: None,
            account_token_revision: Some(revision),
            client_context_id: None,
            tool_use: Default::default(),
            cooldown_scope: None,
            retry_at_ms: None,
            consecutive_failures: None,
            latency_ms: 0,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            quota_snapshot: None,
            routing: None,
            requested_model: None,
            resolved_model: None,
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: WireApi::Responses,
            transport: Default::default(),
            service_tier: Default::default(),
            applied_service_tier: None,
            success: false,
            http_status: 403,
            error_category: Some(code.into()),
            upstream_error: None,
            image_usage: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn committed_usage_refreshes_only_the_current_grants_quota() {
        use zenith_relay_core::{
            providers::chatgpt::parse_codex_usage,
            scheduler::refresh::{RefreshFreshness, RefreshKind},
        };
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = native_account(
            &store,
            OAuthClientKind::Codex,
            "fixture",
            "http://fixture.example.test:8080",
        );
        let now = now_ms();
        row.operating.in_pool = true;
        row.operating.subscription.updated_at_ms = Some(now);
        row.operating.subscription.active_until_ms = Some(now + 3_600_000);
        let id = row.operating.binding.to_string();
        let scope = refresh::identity(row.operating.revision);
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let pool = Pool::new(store.clone())
            .unwrap()
            .with_probe_reader(|_, _, _, _| panic!("unexpected probe"));
        let workspace = Arc::new(Workspace {
            pool,
            store,
            work: Mutex::default(),
            proxy_vault: None,
        });
        let auth = &workspace.pool.auth;
        let current = auth
            .authority
            .prepare(&id, now, 0, auth.refresh.as_ref())
            .await
            .unwrap();
        let mut event = rejection(&id, current.dispatch_revision().clone(), "fixture");
        event.success = true;
        event.http_status = 200;
        event.error_category = None;
        let mut quota = parse_codex_usage(br#"{"rate_limit":{
            "primary_window":{"used_percent":40,"limit_window_seconds":18000,"reset_after_seconds":7200}
        }}"#, now).unwrap().quota.normalize(&Default::default()).unwrap().0;
        quota.provider_credits_observed_at_ms = Some(now);
        event.quota_snapshot = Some(quota.clone());
        let observer = &workspace.pool.usage;
        let submit = observer.callback(&workspace.pool.live.lock().unwrap().bindings);
        submit(event);
        let observation = observer
            .receive
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_recv()
            .unwrap();
        let mut store = workspace.store.lock().unwrap();
        refresh::reconcile(&workspace, &store);
        observation.apply(&workspace, &mut store);
        assert_eq!(store.accounts[0].operating.quota, quota);
        let service = &workspace.pool.refresh;
        assert!(matches!(
            service.freshness(&scope, RefreshKind::Quota),
            RefreshFreshness::Fresh { .. }
        ));
        assert_eq!(
            service.freshness(&scope, RefreshKind::Models),
            RefreshFreshness::Unknown
        );
    }

    #[tokio::test]
    async fn fresh_rejection_with_an_old_week_survives_runtime_reconstruction() {
        use zenith_relay_core::{QUOTA_STALE_AFTER_MS, providers::chatgpt::parse_codex_usage};
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "synthetic-access",
            "http://excel.example.test:8080",
        );
        row.operating.in_pool = true;
        let id = row.operating.binding.to_string();
        row.operating.quota = parse_codex_usage(br#"{"rate_limit":{
            "primary_window":{"used_percent":40,"limit_window_seconds":18000,"reset_after_seconds":7200},
            "secondary_window":{"used_percent":30,"limit_window_seconds":604800,"reset_after_seconds":86400}
        }}"#, now_ms() - QUOTA_STALE_AFTER_MS - 1_000).unwrap().quota.normalize(&Default::default()).unwrap().0;
        let week = row.operating.quota.secondary.clone();
        assert!(week.is_some());
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let workspace = Workspace {
            pool: Pool::new(store.clone()).unwrap(),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        };
        assert!(workspace.pool.runtime().candidate_runtime_statuses()[0].available);
        let auth = &workspace.pool.auth;
        let current = auth
            .authority
            .prepare(&id, now_ms(), 0, auth.refresh.as_ref())
            .await
            .unwrap();
        let observer = &workspace.pool.usage;
        let submit = observer.callback(&workspace.pool.live.lock().unwrap().bindings);
        submit(rejection(
            &id,
            current.dispatch_revision().clone(),
            error_codes::UPSTREAM_QUOTA_EXHAUSTED,
        ));
        let observation = observer
            .receive
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .try_recv()
            .unwrap();
        {
            let mut store = workspace.store.lock().unwrap();
            observation.apply(&workspace, &mut store);
            let quota = &store.accounts[0].operating.quota;
            assert!(!quota.limit_reached);
            assert!(quota.primary.as_ref().unwrap().is_exhausted());
            assert_eq!(quota.secondary, week);
        }
        let rebuilt = Pool::new(workspace.store.clone()).unwrap();
        for pool in [&workspace.pool, &rebuilt] {
            let row = &pool.runtime().candidate_runtime_statuses()[0];
            assert!(!row.available && row.quota_wait);
        }
    }

    #[tokio::test]
    async fn only_the_current_dispatch_incarnation_can_mark_a_hosted_card_failed() {
        let root = tempfile::tempdir().unwrap();
        let mut store = fixture_store(root.path());
        let mut row = native_account(
            &store,
            OAuthClientKind::ExcelBps,
            "synthetic-access",
            "http://excel.example.test:8080",
        );
        row.operating.in_pool = true;
        let id = row.operating.binding.to_string();
        let target = Target::from(&row);
        store.accounts.push(row);
        let store = Arc::new(Mutex::new(store));
        let workspace = Workspace {
            pool: Pool::new(store.clone()).unwrap(),
            store,
            work: Mutex::default(),
            proxy_vault: None,
        };
        let auth = &workspace.pool.auth;
        let prepare = || {
            auth.authority
                .prepare(&id, now_ms(), 0, auth.refresh.as_ref())
        };
        let stale = prepare().await.unwrap();
        auth.authority
            .register(&id, stale.tokens.clone(), AccountAuthState::Active)
            .await
            .unwrap();
        let current = prepare().await.unwrap();
        let observer = &workspace.pool.usage;
        let submit = observer.callback(&workspace.pool.live.lock().unwrap().bindings);
        let mut receive = observer.receive.lock().unwrap().take().unwrap();
        let code = error_codes::UPSTREAM_ACCOUNT_DISABLED;
        let mut store = workspace.store.lock().unwrap();

        submit(rejection(&id, stale.dispatch_revision().clone(), code));
        receive.try_recv().unwrap().apply(&workspace, &mut store);
        assert!(store.accounts[0].operating.last_error.is_none());

        submit(rejection(&id, current.dispatch_revision().clone(), code));
        let observation = receive.try_recv().unwrap();
        assert_eq!(observation.target.id, target.id);
        observation.apply(&workspace, &mut store);
        assert_eq!(
            store.accounts[0].operating.health,
            AccountHealthState::Blocked
        );
        let inventory = super::super::super::inventory(&store, now_ms());
        assert_eq!(inventory["items"][0]["last_error_code"], code);
        assert!(!workspace.pool.runtime().candidate_runtime_order()[0].available);
    }
}
