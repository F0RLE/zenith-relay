use crate::{
    codex_config::load_api_key_for_launch,
    launcher::{is_codex_running, launch_codex_with_profile},
    local_pool::{
        accounts::quota_refresh::{NativeProfile, sync_managed_account_profile},
        error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult},
        profiles::{catalog, codex, repair::TargetProvider, snapshots},
        state::DesktopState,
        store::secret_store,
    },
    platform::default_codex_home,
};
use serde::Serialize;
use std::path::Path;
use tauri::State;
use zenith_relay_core::providers::connectors::AccountAction;

pub(crate) mod actions;
pub(crate) mod gateway;
mod policy;
mod process;

use catalog::{
    CodexCatalogPurpose, DirectCodexCatalog, load_direct_source_api_key, prepare_pool_catalog,
};

pub(crate) use actions::restore_managed_profiles_before_reset;
use policy::{GatewayOAuthBindingRequest, gateway_oauth_binding_request};
use process::{
    restart_codex_after_failed_change, restart_codex_after_restore, stop_codex_and_sync_account,
    stop_codex_and_sync_account_at, stop_codex_for_profile_change,
};

fn profile_switch<'a>(
    state: &DesktopState,
    profile_dir: &'a Path,
    backups: &'a Path,
    target: TargetProvider,
) -> codex::ProfileSwitch<'a> {
    codex::ProfileSwitch::new(profile_dir, backups).with_history(
        &state.transient_root(),
        &state.history_repair_backup_root(),
        target.as_str(),
    )
}

fn attach_codex_gateway_with_history(
    state: &DesktopState,
    profile_dir: &Path,
    key_id: &str,
    base_url: &str,
    secret: &str,
    options: codex::GatewayAttachOptions<'_>,
) -> Result<codex::ProfileBinding, CommandError> {
    codex::attach_gateway(
        profile_switch(
            state,
            profile_dir,
            &state.profile_backup_root(),
            TargetProvider::ZenithRelayLocal,
        ),
        key_id,
        base_url,
        secret,
        options,
    )
    .map_err(Into::into)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileActivation {
    binding: codex::ProfileBinding,
}
