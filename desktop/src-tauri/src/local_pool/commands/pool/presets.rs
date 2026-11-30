use super::super::{fence_runtime_candidates, restart_or_rollback, run_blocking};
use crate::{
    files::atomic_write,
    local_pool::{
        error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult},
        models::ProviderSourceRecord,
        state::DesktopState,
        store::LocalPoolStore,
    },
};
use std::collections::BTreeSet;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use zenith_relay_core::protocol::{
    ConfigurationPreset, ConfigurationPresetApplyInput, ConfigurationPresetApplyResult,
    ConfigurationPresetPreview, ConfigurationPresetSettings, SourcePresetRule,
};

mod resolve;
mod snapshot;
#[cfg(test)]
mod tests;

use resolve::{
    local_configuration_diff, local_preset_revision, prepare_local_configuration_preset,
};
use snapshot::LocalPresetSnapshot;

type CommandResult<T> = std::result::Result<T, CommandError>;
const MAX_PRESET_BYTES: usize = 1024 * 1024;

pub async fn export_local_configuration_preset(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<String>> {
    let preset = {
        let _mutation = state.setup_guard().await;
        let state = state.inner().clone();
        run_blocking(move || Ok(LocalPresetSnapshot::read(&state)?.preset)).await?
    };
    run_blocking(move || write_configuration_preset(&preset, &app))
        .await
        .map_err(Into::into)
}

pub async fn preview_local_configuration_preset(
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<Option<ConfigurationPresetPreview>> {
    let Some(preset) = run_blocking(move || read_configuration_preset(&app)).await? else {
        return Ok(None);
    };
    let _mutation = state.setup_guard().await;
    let state = state.inner().clone();
    Ok(Some(
        run_blocking(move || {
            let snapshot = LocalPresetSnapshot::read(&state)?;
            let prepared = prepare_local_configuration_preset(&snapshot, preset)?;
            prepared.validate_sources(&snapshot, false)?;
            Ok(ConfigurationPresetPreview {
                base_revision: local_preset_revision(&snapshot.preset)?,
                changes: local_configuration_diff(&snapshot.preset, &prepared.target)?,
                preset: prepared.resolved,
            })
        })
        .await?,
    ))
}

fn read_configuration_preset(app: &AppHandle) -> LocalResult<Option<ConfigurationPreset>> {
    let Some(path) = app
        .dialog()
        .file()
        .add_filter("Zenith Relay configuration", &["json"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| {
        LocalPoolError::new(ErrorCode::InvalidState, "selected preset path is invalid")
    })?;
    let content =
        crate::files::read_regular_file_bounded(&path, MAX_PRESET_BYTES as u64).map_err(|_| {
            LocalPoolError::new(ErrorCode::Io, "configuration preset could not be read")
        })?;
    serde_json::from_slice(&content).map(Some).map_err(|_| {
        LocalPoolError::invalid_state(
            "configuration preset is invalid or contains unsupported fields",
        )
    })
}

pub async fn apply_local_configuration_preset(
    input: ConfigurationPresetApplyInput,
    state: State<'_, DesktopState>,
) -> CommandResult<ConfigurationPresetApplyResult> {
    let _mutation = state.setup_guard().await;
    let desktop = state.inner().clone();
    let mut plan = run_blocking(move || prepare_preset_apply(&desktop, input)).await?;
    if plan.result.changes.is_empty() {
        return Ok(plan.result);
    }
    let account_ids = plan
        .target
        .accounts
        .iter()
        .map(|rule| rule.id.clone())
        .collect::<Vec<_>>();
    let source_ids = plan
        .target
        .sources
        .iter()
        .map(|rule| rule.id.clone())
        .collect::<Vec<_>>();
    let runtime = state.gateway.runtime().await;
    // Keep the previous graph fenced through persistence, replacement and rollback.
    let _dispatch_fences = fence_runtime_candidates(runtime.as_deref(), &account_ids, &source_ids);
    let previous_image_opt_ins =
        commit_preset_rules(&mut *state.store()?, &mut plan.previous, &plan.target)?;
    restart_or_rollback(&state, || {
        let mut store = state.store()?;
        write_preset_rules(&mut store, &plan.previous, Some(&previous_image_opt_ins))
    })
    .await?;
    Ok(plan.result)
}

struct PresetApplyPlan {
    previous: ConfigurationPresetSettings,
    target: ConfigurationPresetSettings,
    result: ConfigurationPresetApplyResult,
}

fn prepare_preset_apply(
    state: &DesktopState,
    input: ConfigurationPresetApplyInput,
) -> LocalResult<PresetApplyPlan> {
    let snapshot = LocalPresetSnapshot::read(state)?;
    let previous_revision = local_preset_revision(&snapshot.preset)?;
    if input.base_revision != previous_revision {
        return Err(preset_changed());
    }
    let prepared = prepare_local_configuration_preset(&snapshot, input.preset)?;
    let changes = local_configuration_diff(&snapshot.preset, &prepared.target)?;
    prepared.validate_sources(&snapshot, !changes.is_empty())?;
    let revision = if changes.is_empty() {
        previous_revision.clone()
    } else {
        local_preset_revision(&prepared.target)?
    };
    Ok(PresetApplyPlan {
        previous: snapshot.preset.settings,
        target: prepared.target.settings,
        result: ConfigurationPresetApplyResult {
            previous_revision,
            revision,
            changes,
        },
    })
}

fn preset_changed() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Conflict,
        "local configuration changed; preview the preset again",
    )
}

fn commit_preset_rules(
    store: &mut LocalPoolStore,
    previous: &mut ConfigurationPresetSettings,
    target: &ConfigurationPresetSettings,
) -> LocalResult<BTreeSet<String>> {
    previous
        .routing
        .pool_routing
        .clone_from(&store.gateway().pool_routing);
    let images = store
        .accounts()
        .iter()
        .filter(|account| account.image_pool_enabled)
        .map(|account| account.account.id.clone())
        .collect();
    write_preset_rules(store, target, None)?;
    Ok(images)
}

fn write_preset_rules(
    store: &mut LocalPoolStore,
    settings: &ConfigurationPresetSettings,
    previous_image_opt_ins: Option<&BTreeSet<String>>,
) -> LocalResult<()> {
    // Setup edits are serialized, but runtime observations can still arrive.
    // Apply only preset fields to the latest records, including during rollback.
    let mut sources = store.sources().to_vec();
    let mut accounts = store.accounts().to_vec();
    if sources.len() != settings.sources.len() || accounts.len() != settings.accounts.len() {
        return Err(preset_changed());
    }
    for (source, rule) in sources.iter_mut().zip(&settings.sources) {
        if source.id != rule.id {
            return Err(preset_changed());
        }
        apply_source_preset_policy(source, rule);
    }
    for (account, rule) in accounts.iter_mut().zip(&settings.accounts) {
        if account.account.id != rule.id {
            return Err(preset_changed());
        }
        account.account.enabled = rule.enabled;
        account.account.in_pool = rule.in_pool;
        account.image_pool_enabled = rule.in_pool
            && previous_image_opt_ins
                .map_or(account.image_pool_enabled, |ids| ids.contains(&rule.id));
        account.allowed_models = rule.allowed_models.clone();
        account.excluded_models = rule.excluded_models.clone();
        account.priority = rule.priority;
        account.weight = rule.weight.max(1);
    }
    let mut gateway = store.gateway().clone();
    gateway.max_retry_candidates = settings.routing.max_retry_candidates;
    if let Some(policy) = &settings.routing.tool_policy {
        gateway.tool_policy = policy.clone();
    }
    gateway.pool_routing = settings.routing.pool_routing.clone();
    gateway.default_service_tier = settings.routing.default_service_tier;
    gateway.image_base_model = settings.routing.image_base_model.clone();
    gateway.quota_request_timeout_seconds = settings.quota.request_timeout_seconds;
    gateway.account_proxy_required = settings.quota.account_proxy_required;
    gateway.hidden_models = settings.hidden_models.clone();
    gateway.model_price_overrides = settings.model_price_overrides.clone();
    gateway.model_reasoning_allowed_levels = settings.model_reasoning_allowed_levels.clone();
    gateway.model_context_policies = settings.model_context_policies.clone();
    gateway.model_service_tier_overrides = settings.model_service_tier_overrides.clone();
    gateway.model_display_order = settings.model_display_order.clone();
    store.replace_pool_configuration(gateway, sources, accounts)
}

pub(super) fn apply_source_preset_policy(
    source: &mut ProviderSourceRecord,
    rule: &SourcePresetRule,
) {
    source.pricing_provider = rule.pricing_provider.clone();
    source.official_provider_family = rule.official_provider_family.clone();
    source.protocol_bindings = rule.protocol_bindings.clone();
    source.enabled = rule.enabled;
    source.in_pool = rule.in_pool;
    source.allowed_models = rule.allowed_models.clone();
    source.excluded_models = rule.excluded_models.clone();
    source.priority = rule.priority;
    source.weight = rule.weight.max(1);
    source.recovery_delay_seconds = rule.recovery_delay_seconds;
    source.model_price_overrides = rule.model_price_overrides.clone();
}

fn write_configuration_preset(
    preset: &ConfigurationPreset,
    app: &AppHandle,
) -> LocalResult<Option<String>> {
    let Some(path) = app
        .dialog()
        .file()
        .add_filter("Zenith Relay configuration", &["json"])
        .set_file_name(format!(
            "zenith-relay-configuration-{}.json",
            chrono::Utc::now().format("%Y%m%d-%H%M%S")
        ))
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| {
        LocalPoolError::new(ErrorCode::InvalidState, "selected preset path is invalid")
    })?;
    let content = serde_json::to_string_pretty(preset).map_err(|_| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "configuration preset could not be serialized",
        )
    })?;
    if content.len() >= MAX_PRESET_BYTES {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "configuration preset is too large",
        ));
    }
    atomic_write(&path, &format!("{content}\n"))
        .map_err(|message| LocalPoolError::new(ErrorCode::InvalidState, message))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}
