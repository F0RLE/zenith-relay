use super::super::*;

pub(super) async fn activate_account_profile(
    account_id: &str,
    state: &DesktopState,
) -> Result<ProfileActivation, CommandError> {
    let profile = NativeProfile::prepare(state, account_id, AccountAction::NativeProfile).await?;
    let profile_dir = default_codex_home();
    profile.validate(state)?;
    let stopped = stop_codex_and_sync_account_at(state, &profile_dir).await?;
    let activation_result = profile
        .attach(state, |account_id, prepared| {
            let binding = codex::attach_account_explicit(
                profile_switch(
                    state,
                    &profile_dir,
                    &state.profile_backup_root(),
                    TargetProvider::Openai,
                ),
                account_id,
                prepared.tokens(),
                prepared.provider_account_id(),
            )?;
            Ok(ProfileActivation { binding })
        })
        .await;
    restart_codex_after_failed_change(stopped, activation_result, || {
        launch_codex_with_profile(state)
    })
}
