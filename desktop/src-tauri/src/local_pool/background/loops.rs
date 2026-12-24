use super::super::{
    accounts::quota_refresh::refresh_account_models_once,
    runtime::queue_active_client_catalog_refresh, state::DesktopState,
};
use std::{collections::BTreeSet, fmt::Display, sync::Arc};
use tauri::{AppHandle, Emitter, Manager};
use zenith_relay_core::{
    model_metadata::ModelMetadataCatalogLoader,
    pricing::{
        CatalogRefreshDeadline, CatalogRefreshOutcome, PricingCatalogLoader, pricing_refresh_delay,
    },
    providers::chatgpt::{
        CODEX_RELEASE_REFRESH_INTERVAL, configure_codex_client_version,
        refresh_codex_client_release,
    },
    unix_time_ms as current_time_ms,
};

/// Keeps Relay's own OAuth identity aligned with the newest published Rust
/// Codex release. This is intentionally independent of pool activity: a
/// paused or empty pool must still pick up a newer identity for its next use.
pub(super) async fn codex_release_loop() {
    loop {
        match refresh_codex_client_release().await {
            Ok(release) => {
                let _ = configure_codex_client_version(release.version());
            }
            Err(error) => crate::diagnostics::record_error(
                "background-codex-release",
                Some("refresh_failed"),
                &error.to_string(),
                &[],
            ),
        }
        tokio::time::sleep(CODEX_RELEASE_REFRESH_INTERVAL).await;
    }
}

pub(super) async fn usage_maintenance_loop(app: AppHandle) {
    let mut next_database_run = std::time::Instant::now();
    let mut observed_revision = None;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let state = app.state::<DesktopState>().inner().clone();
        let revision = state.telemetry.maintenance_revision();
        let database_due =
            observed_revision != Some(revision) || std::time::Instant::now() >= next_database_run;
        let details = match tauri::async_runtime::spawn_blocking(move || {
            zenith_relay_core::gateway::release_expired_cache_entries();
            if !database_due {
                return Ok(None);
            }
            let removed = state
                .telemetry
                .maintain_usage()
                .map_err(|error| ("retention", error))?;
            let delay = if removed > 0 {
                std::time::Duration::from_secs(60)
            } else {
                state
                    .telemetry
                    .next_maintenance_delay()
                    .map_err(|error| ("schedule", error))?
            };
            Ok::<_, (&str, super::super::error::LocalPoolError)>(Some((removed, delay)))
        })
        .await
        {
            Ok(Ok(Some((removed, delay)))) => {
                next_database_run = std::time::Instant::now() + delay;
                observed_revision = Some(revision);
                if removed > 0 {
                    notify_usage_and_state_changed(&app);
                }
                continue;
            }
            Ok(Ok(None)) => continue,
            Ok(Err((stage, error))) => {
                let mut details = vec![
                    ("stage", stage.into()),
                    ("error_code", format!("{:?}", error.code)),
                ];
                if let Some(code) = error.sqlite_code {
                    details.push(("sqlite_code", code.to_string()));
                }
                details
            }
            Err(_) => vec![("stage", "worker".into())],
        };
        crate::diagnostics::record_error(
            "usage-maintenance",
            Some("retention_failed"),
            "Usage history maintenance did not complete",
            &details,
        );
    }
}

pub(super) fn start_catalog_refresh(app: &AppHandle) {
    let _pricing_worker = tauri::async_runtime::spawn(catalog_refresh_loop(
        app.clone(),
        "background-pricing",
        DesktopState::pricing_loader,
        PricingCatalogLoader::next_refresh_deadline,
        |loader| async move { loader.wait_for_schedule_change().await },
        |loader| async move { loader.refresh(false).await },
    ));
    let state = app.state::<DesktopState>().inner().clone();
    let _metadata_worker = tauri::async_runtime::spawn(catalog_refresh_loop(
        app.clone(),
        "background-model-metadata",
        DesktopState::model_metadata_loader,
        ModelMetadataCatalogLoader::next_refresh_deadline,
        |loader| async move { loader.wait_for_schedule_change().await },
        move |loader| {
            let state = state.clone();
            async move {
                // A stale-source transition can publish a new revision even
                // if the fetch failed. Status-only refreshes need no rewrite.
                let before = loader.snapshot().revision.clone();
                let result = loader.refresh(false).await;
                if loader.snapshot().revision != before {
                    queue_active_client_catalog_refresh(&state);
                }
                result
            }
        },
    ));
}

async fn catalog_refresh_loop<L, W, R, E>(
    app: AppHandle,
    diagnostic: &'static str,
    loader_from_state: fn(&DesktopState) -> Arc<L>,
    deadline: fn(&L, u64) -> CatalogRefreshDeadline,
    wait_for_schedule_change: impl Fn(Arc<L>) -> W,
    refresh: impl Fn(Arc<L>) -> R,
) where
    W: Future<Output = ()>,
    R: Future<Output = Result<CatalogRefreshOutcome, E>>,
    E: Display,
{
    let instance_id = app
        .state::<DesktopState>()
        .root
        .to_string_lossy()
        .into_owned();
    loop {
        let loader = loader_from_state(&app.state::<DesktopState>());
        let now_ms = current_time_ms();
        let delay = pricing_refresh_delay(&instance_id, deadline(&loader, now_ms), now_ms);
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = wait_for_schedule_change(loader) => continue,
        }

        let loader = loader_from_state(&app.state::<DesktopState>());
        let now_ms = current_time_ms();
        if deadline(&loader, now_ms).at_ms > now_ms {
            continue;
        }
        if let Err(error) = refresh(loader).await {
            crate::diagnostics::record_error(
                diagnostic,
                Some("refresh_failed"),
                &error.to_string(),
                &[],
            );
        }
        // Both catalogs affect usage pricing, and failures still change status.
        notify_usage_and_state_changed(&app);
    }
}

fn notify_usage_and_state_changed(app: &AppHandle) {
    let _ = app.emit("zenith-usage-recorded", ());
    let _ = app.emit("zenith-state-changed", ());
}

/// Start a one-shot model discovery for accounts that have just become local
/// pool members.
///
/// A membership change needs immediate model discovery, otherwise the UI can
/// show a fresh quota together with an empty model list until the user
/// manually refreshes it. Keep this one-shot work off the command path and
/// join the independent model-kind job in the common refresh service.
pub(crate) fn refresh_account_models_in_background(app: AppHandle, account_ids: Vec<String>) {
    let account_ids = account_ids
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    if account_ids.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let state = app.state::<DesktopState>();
        for account_id in account_ids {
            refresh_account_models_and_notify(&state, &app, &account_id).await;
        }
    });
}

/// Runs one model discovery attempt and publishes both its result and a
/// redacted diagnostic consistently for manual and scheduled refreshes.
async fn refresh_account_models_and_notify(
    state: &DesktopState,
    app: &AppHandle,
    account_id: &str,
) {
    if let Err(error) = refresh_account_models_once(state, account_id).await {
        crate::diagnostics::record_error(
            "background-account-models",
            Some("refresh_failed"),
            &error.message,
            &[("account", crate::diagnostics::hash_identifier(account_id))],
        );
    }
    // The model list and any persisted discovery error are both part of the
    // runtime snapshot, so notify the frontend after each account rather than
    // waiting for a bulk operation to finish.
    let _ = app.emit("zenith-state-changed", ());
}
