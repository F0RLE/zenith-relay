use super::DesktopState;
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{AccountMetadataSink, MetadataSinkError},
        oauth_flow::{OAuthFlowEvent, OAuthFlowEventSink, OAuthFlowManager, OAuthFlowStatus},
    },
    host::GatewayManager,
    response_affinity::DesktopResponseAffinityStore,
    runtime::{current_time_ms, sync_runtime_account_state},
    store::LocalPoolStore,
    usage_writer::{DesktopUsageWriter, DesktopUsageWriterParts},
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager, UserAttentionType};
use zenith_relay_core::{
    ResponseAffinityStore, RuntimeActivitySnapshot, UsageCallback, accounts::TokenVersion,
};

impl DesktopState {
    pub(crate) fn account_metadata_sink(&self) -> Arc<StoreAccountMetadata> {
        Arc::new(StoreAccountMetadata {
            store: self.store.clone(),
            gateway: self.gateway.clone(),
            events: self.oauth_events.clone(),
        })
    }

    pub(crate) fn oauth_flow(&self) -> OAuthFlowManager<NativeSecretBackend, DesktopOAuthEvents> {
        self.oauth_flow.clone()
    }

    pub(crate) fn set_app_handle(&self, app: tauri::AppHandle) {
        self.oauth_events.set_app_handle(app);
    }

    pub(crate) fn runtime_activity_callback(
        &self,
    ) -> impl Fn(RuntimeActivitySnapshot) + Send + Sync + 'static {
        let events = self.oauth_events.clone();
        let refresh = self.refresh.clone();
        move |activity| {
            if activity.in_flight > 0 || activity.active_request_count > 0 {
                refresh.set_member_active(&activity.member_key);
            }
            events.emit_runtime_activity(activity);
        }
    }

    pub(crate) fn runtime_team_breaker_callback(
        &self,
    ) -> impl Fn(Vec<String>) + Send + Sync + 'static {
        let store = self.store.clone();
        let events = self.oauth_events.clone();
        move |account_ids| {
            let changed = store
                .lock()
                .ok()
                .and_then(|mut store| store.block_accounts_for_team(&account_ids).ok())
                .unwrap_or(false);
            if changed {
                events.emit_state_changed();
            }
        }
    }

    pub fn usage_callback(&self) -> UsageCallback {
        self.usage_writer
            .get_or_init(|| {
                let callback = DesktopUsageWriter::new(DesktopUsageWriterParts {
                    telemetry: self.telemetry.clone(),
                    store: self.store.clone(),
                    transient_root: self.transient_root(),
                    refresh: self.refresh.clone(),
                    wake: self.wake.clone(),
                    failed: self.failed_usage_writes.clone(),
                    wake_notify: self.wake_notify.clone(),
                    state_events: self.oauth_events.clone(),
                })
                .callback();
                crate::local_pool::usage_writer::offload(callback, self.failed_usage_writes.clone())
            })
            .clone()
    }

    pub(crate) fn runtime_model_catalog_callback(
        &self,
    ) -> impl Fn(String, u64) -> bool + Send + Sync + 'static {
        let weak = Arc::downgrade(&self.owner);
        move |account_id, delay_ms| {
            let Some(owner) = weak.upgrade() else {
                return false;
            };
            if !owner
                .refresh_started
                .load(std::sync::atomic::Ordering::Acquire)
            {
                return false;
            }
            // Never wait for inventory persistence in the network handler. A
            // rejected hint is retried on the next observed response header.
            let Ok(store) = owner.store.try_lock() else {
                return false;
            };
            let Ok((account, fence)) = store.account_refresh_scope(&account_id) else {
                return false;
            };
            if !account.can_monitor_quota() {
                return false;
            }
            owner.refresh.schedule_after(
                &fence.identity(),
                zenith_relay_core::scheduler::refresh::RefreshKind::Models,
                delay_ms,
            )
        }
    }

    pub(crate) fn response_affinity_store(&self) -> Arc<dyn ResponseAffinityStore> {
        Arc::new(DesktopResponseAffinityStore::new(
            self.telemetry.clone(),
            self.failed_affinity_writes.clone(),
        ))
    }
}

pub(crate) struct StoreAccountMetadata {
    store: Arc<Mutex<LocalPoolStore>>,
    gateway: GatewayManager,
    events: DesktopOAuthEvents,
}

#[derive(Clone, Default)]
pub(crate) struct DesktopOAuthEvents {
    app: Arc<Mutex<Option<tauri::AppHandle>>>,
}

impl DesktopOAuthEvents {
    pub(in crate::local_pool) fn is_attached(&self) -> bool {
        self.app.lock().is_ok_and(|app| app.is_some())
    }

    fn set_app_handle(&self, app: tauri::AppHandle) {
        if let Ok(mut app_handle) = self.app.lock() {
            *app_handle = Some(app);
        }
    }

    pub(in crate::local_pool) fn emit_state_changed(&self) {
        if let Some(app) = self.app.lock().ok().and_then(|app| app.clone()) {
            let _ = app.emit("zenith-state-changed", ());
        }
    }

    pub(in crate::local_pool) fn emit_proxy_pool_changed(&self) {
        if let Some(app) = self.app.lock().ok().and_then(|app| app.clone()) {
            let _ = app.emit("zenith-proxy-pool-changed", ());
        }
    }

    pub(in crate::local_pool) fn emit_runtime_activity(&self, activity: RuntimeActivitySnapshot) {
        if let Some(app) = self.app.lock().ok().and_then(|app| app.clone()) {
            let _ = app.emit("zenith-runtime-activity", activity);
        }
    }

    pub(in crate::local_pool) fn emit_usage_recorded(&self) {
        if let Some(app) = self.app.lock().ok().and_then(|app| app.clone()) {
            let _ = app.emit("zenith-usage-recorded", ());
        }
    }
}

impl OAuthFlowEventSink for DesktopOAuthEvents {
    fn emit(&self, event: OAuthFlowEvent) {
        let app = self.app.lock().ok().and_then(|app| app.clone());
        if let Some(app) = app {
            if event.status == OAuthFlowStatus::CallbackReceived {
                crate::tray::show_main_window(&app);
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.request_user_attention(Some(UserAttentionType::Informational));
                }
            }
            // Keep the sign-in surface open until completion commits the account.
            // Destroying a draft window drops its ephemeral browser profile.
            if closes_sign_in_window(event.status) {
                crate::local_pool::commands::oauth::close_sign_in_window(&event.login_id);
            }
            let _ = app.emit("relay-oauth-status", event);
        }
    }
}

fn closes_sign_in_window(status: OAuthFlowStatus) -> bool {
    !matches!(
        status,
        OAuthFlowStatus::Pending | OAuthFlowStatus::CallbackReceived
    )
}

impl AccountMetadataSink for StoreAccountMetadata {
    fn persist_generation<'a>(
        &'a self,
        local_account_id: &'a str,
        generation: u64,
        updated_at_ms: u64,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), MetadataSinkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut store = self.store.lock().map_err(|_| MetadataSinkError)?;
            let mut account = store
                .account(local_account_id)
                .cloned()
                .ok_or(MetadataSinkError)?;
            account
                .account
                .set_token_version(TokenVersion::known(generation, updated_at_ms));
            store.upsert_account(account).map_err(|_| MetadataSinkError)
        })
    }

    fn persist_auth_state<'a>(
        &'a self,
        local_account_id: &'a str,
        auth_state: zenith_relay_core::accounts::AccountAuthState,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<(), MetadataSinkError>> + Send + 'a>> {
        Box::pin(async move {
            let change = {
                let mut store = self.store.lock().map_err(|_| MetadataSinkError)?;
                let mut account = store
                    .account(local_account_id)
                    .cloned()
                    .ok_or(MetadataSinkError)?;
                let change = (account.account.auth_state != auth_state)
                    .then_some((account.oauth_client_kind, account.account.token_generation));
                account.account.auth_state = auth_state;
                store
                    .upsert_account(account)
                    .map_err(|_| MetadataSinkError)?;
                change
            };
            if let Some((client, generation)) = change {
                crate::local_pool::accounts::authority::diagnostics::record_auth_change(
                    local_account_id,
                    client,
                    generation,
                    auth_state,
                );
            }
            if let Some(runtime) = self.gateway.runtime().await {
                // The gateway lock can yield while a newer account edit is
                // persisted. Read and apply the current state under one lock.
                let store = self.store.lock().map_err(|_| MetadataSinkError)?;
                if let Some(account) = store.account(local_account_id) {
                    sync_runtime_account_state(&runtime, account, current_time_ms());
                }
            }
            if change.is_some() {
                self.events.emit_state_changed();
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_window_stays_open_while_oauth_completes() {
        for status in [OAuthFlowStatus::Pending, OAuthFlowStatus::CallbackReceived] {
            assert!(!closes_sign_in_window(status), "{status:?}");
        }
        for status in [
            OAuthFlowStatus::CallbackRejected,
            OAuthFlowStatus::Canceled,
            OAuthFlowStatus::Completed,
            OAuthFlowStatus::Expired,
            OAuthFlowStatus::Failed,
        ] {
            assert!(closes_sign_in_window(status), "{status:?}");
        }
    }
}
