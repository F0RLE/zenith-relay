use super::{CHANGED, expected, local};
use crate::local_pool::{DesktopState, hosted_copy};
use serde::Serialize;
use tauri::{State, WebviewWindow};
use uuid::Uuid;
use zenith_relay_hosted_device::{CopyKey, CopyPlan, CopyState, MAX_COPY_BATCH};

pub(super) static COPYING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PENDING: &str = "copy_review_pending";
const INVALID: &str = "invalid_copy_review";

#[derive(Serialize)]
pub(crate) struct Review {
    plans: Vec<CopyPlan>,
    code: String,
}

#[derive(Serialize)]
pub(crate) struct Preparation {
    review: Option<Review>,
    unavailable: Vec<Uuid>,
}

fn dto(keys: &[CopyKey]) -> Option<Review> {
    (!keys.is_empty()).then(|| Review {
        plans: keys.iter().map(|k| k.review().plan.clone()).collect(),
        code: keys
            .iter()
            .map(|k| k.review().code())
            .collect::<Vec<_>>()
            .join("\n"),
    })
}

fn current(state: &DesktopState, invitation: &str) -> Result<Vec<CopyKey>, &'static str> {
    let device = expected(invitation)?;
    let keys = hosted_copy::load(state)?;
    if keys.iter().any(|k| !k.belongs_to(device.target())) {
        return Err(CHANGED);
    }
    Ok(keys)
}

fn pending(
    state: &DesktopState,
    invitation: &str,
    operation: Uuid,
) -> Result<CopyKey, &'static str> {
    current(state, invitation)?
        .into_iter()
        .find(|k| k.review().plan.operation_id == operation)
        .ok_or(CHANGED)
}

#[tauri::command]
pub(crate) async fn list_hosted_copy_sources(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
) -> Result<Vec<hosted_copy::SourceChoice>, &'static str> {
    let state = state.inner().clone();
    local(&window, move || {
        hosted_copy::choices(&state, expected(&invitation)?.target())
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_hosted_copy(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
) -> Result<Option<Review>, &'static str> {
    let state = state.inner().clone();
    local(&window, move || Ok(dto(&current(&state, &invitation)?))).await
}

#[tauri::command]
pub(crate) async fn save_hosted_copy_review(
    window: WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
    invitation: String,
    operations: Vec<Uuid>,
) -> Result<(), &'static str> {
    let state = state.inner().clone();
    local(&window, move || {
        let review = dto(&current(&state, &invitation)?).ok_or(CHANGED)?;
        if !review.plans.iter().map(|p| p.operation_id).eq(operations) {
            return Err(CHANGED);
        }
        const SAVE_ERROR: &str = "copy_review_file_unavailable";
        if let Some(path) =
            crate::local_pool::commands::pick_export_path(&app, "desktop-copy.txt", "TXT", "txt")
                .map_err(|_| SAVE_ERROR)?
        {
            crate::files::atomic_write(&path, &review.code).map_err(|_| SAVE_ERROR)?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub(crate) async fn prepare_hosted_copy(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
    source_ids: Vec<Uuid>,
) -> Result<Preparation, &'static str> {
    if source_ids.is_empty()
        || source_ids.len() > MAX_COPY_BATCH
        || source_ids
            .iter()
            .enumerate()
            .any(|(i, id)| id.is_nil() || source_ids[..i].contains(id))
    {
        return Err(INVALID);
    }
    let _copy = COPYING.lock().await;
    let state = state.inner().clone();
    let _setup = state.setup_guard().await;
    let work = state.clone();
    local(&window, move || {
        let device = expected(&invitation)?;
        if !hosted_copy::load(&work)?.is_empty() {
            return Err(PENDING);
        }
        let mut keys = Vec::with_capacity(source_ids.len());
        let mut unavailable = Vec::new();
        for id in source_ids {
            let key = hosted_copy::snapshot(&work, device.target(), Uuid::new_v4(), id, true)
                .and_then(|snap| {
                    CopyKey::create(
                        device.target(),
                        snap.plan,
                        &snap.provider,
                        snap.proxy.as_ref().map(|v| v.as_str()),
                    )
                });
            match key {
                Ok(key) => keys.push(key),
                Err(hosted_copy::UNAVAILABLE | INVALID) => unavailable.push(id),
                Err(error) => return Err(error),
            }
        }
        if !keys.is_empty() {
            hosted_copy::save(&keys)?;
        }
        Ok(Preparation {
            review: dto(&keys),
            unavailable,
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn hosted_copy_status(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
    operation_id: Uuid,
) -> Result<CopyState, &'static str> {
    let _copy = COPYING.lock().await;
    let state = state.inner().clone();
    let key = local(&window, move || pending(&state, &invitation, operation_id)).await?;
    key.status().await
}

#[tauri::command]
pub(crate) async fn confirm_hosted_copy(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
    operation_id: Uuid,
) -> Result<CopyState, &'static str> {
    let _copy = COPYING.lock().await;
    let state = state.inner().clone();
    let expected_invitation = invitation.clone();
    let work = state.clone();
    let key = local(&window, move || {
        pending(&work, &expected_invitation, operation_id)
    })
    .await?;
    let source_id = key.review().plan.source_id;
    let preserve_binding = key
        .review()
        .plan
        .proxy
        .as_ref()
        .is_some_and(|p| p.binding_id.is_some());
    key.commit(async || {
        let _setup = state.setup_guard().await;
        let work = state.clone();
        local(&window, move || {
            let device = expected(&invitation)?;
            hosted_copy::snapshot(
                &work,
                device.target(),
                operation_id,
                source_id,
                preserve_binding,
            )
        })
        .await
    })
    .await
}

#[tauri::command]
pub(crate) async fn clear_hosted_copy(
    window: WebviewWindow,
    state: State<'_, DesktopState>,
    invitation: String,
    operation_id: Uuid,
) -> Result<Option<Review>, &'static str> {
    let _copy = COPYING.lock().await;
    let state = state.inner().clone();
    local(&window, move || {
        let mut keys = current(&state, &invitation)?;
        let count = keys.len();
        keys.retain(|k| k.review().plan.operation_id != operation_id);
        if count == keys.len() {
            return Err(CHANGED);
        }
        hosted_copy::save(&keys)?;
        Ok(dto(&keys))
    })
    .await
}
