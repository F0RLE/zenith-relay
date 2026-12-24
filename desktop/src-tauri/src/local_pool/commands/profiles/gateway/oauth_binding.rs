use super::super::*;

/// Compare only in Rust. A matching workspace, label, email or JWT hint
/// alone is insufficient to use an existing sign-in for a partial import.
pub(super) fn matches_import(state: &DesktopState, login: &codex::CurrentLogin, id: &str) -> bool {
    use crate::local_pool::accounts::{NativeSecretBackend, credentials::CredentialStore};
    if login.managed_account_id.is_some() {
        return false;
    }
    let Ok(grant) = CredentialStore::from_backend(NativeSecretBackend).require(id) else {
        return false;
    };
    state.store().is_ok_and(|store| {
        store.account(id).is_some_and(|record| {
            record.can_match_codex_login(&grant)
                && grant
                    .provider_account_id()
                    .is_some_and(|account| login.matches(account, grant.access_token()))
        })
    })
}

pub(super) async fn resolve_gateway_oauth_binding(
    state: &DesktopState,
    request: GatewayOAuthBindingRequest<'_>,
) -> LocalResult<Option<NativeProfile>> {
    // A missing selection means no binding. Never load or rotate a different
    // account, even when the requested one has exhausted its pool quota.
    match request {
        GatewayOAuthBindingRequest::Disabled | GatewayOAuthBindingRequest::Current => Ok(None),
        GatewayOAuthBindingRequest::Account(id) => {
            NativeProfile::prepare(state, id, AccountAction::GatewayBinding)
                .await
                .map(Some)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::accounts::{
        NativeSecretBackend,
        credentials::{CredentialStore, StoredCodexCredentials},
        records::new_account_record,
    };
    use zenith_relay_core::{accounts::AccountAuthMode, providers::chatgpt::parse_codex_usage};

    #[tokio::test]
    async fn partial_import_requires_the_same_sign_in_and_an_enabled_account() {
        let root = crate::files::test_temp_root("match-native-login");
        let state = DesktopState::open(root.clone()).unwrap();
        let home = root.join("client");
        std::fs::create_dir_all(&home).unwrap();
        let secrets = CredentialStore::from_backend(NativeSecretBackend);
        let now = crate::local_pool::runtime::current_time_ms();
        let id = uuid::Uuid::new_v4().to_string();
        let grant = StoredCodexCredentials::new(
            &id,
            "same".into(),
            None,
            None,
            Some(now + 3_600_000),
            now,
            1,
            None,
            Some("provider".into()),
            None,
            None,
            None,
            false,
        )
        .unwrap();
        let mut record =
            new_account_record(&grant, AccountAuthMode::OAuth, vec![], 0, now).unwrap();
        secrets.save(&grant).unwrap();
        state
            .store()
            .unwrap()
            .upsert_account(record.clone())
            .unwrap();
        let login = |access: &str| {
            let auth = serde_json::json!({"tokens": {
                "access_token": access, "refresh_token": "refresh",
                "id_token": "identity", "account_id": "provider"
            }});
            std::fs::write(home.join("auth.json"), auth.to_string()).unwrap();
            codex::current_login(&home, &state.profile_backup_root()).unwrap()
        };
        assert!(!matches_import(&state, &login("different"), &id));
        let current = login("same");
        assert!(matches_import(&state, &current, &id));
        record.account.enabled = false;
        state.store().unwrap().upsert_account(record).unwrap();
        assert!(!matches_import(&state, &current, &id));
        secrets.delete(&id).unwrap();
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explicit_binding_keeps_an_exhausted_account_and_never_substitutes_another() {
        let root = crate::files::test_temp_root("explicit-native-selection");
        let state = DesktopState::open(root.clone()).unwrap();
        let secrets = CredentialStore::from_backend(NativeSecretBackend);
        let now = crate::local_pool::runtime::current_time_ms();
        let selected = uuid::Uuid::new_v4().to_string();
        let alternative = uuid::Uuid::new_v4().to_string();
        for id in [&selected, &alternative] {
            let grant = StoredCodexCredentials::new(
                id,
                "fixture-access".into(),
                Some("fixture-refresh".into()),
                Some("fixture-identity".into()),
                Some(now + 3_600_000),
                now,
                1,
                None,
                Some(id.clone()),
                None,
                None,
                None,
                false,
            )
            .unwrap();
            let mut record =
                new_account_record(&grant, AccountAuthMode::OAuth, vec![], 0, now).unwrap();
            if id == &selected {
                let quota = parse_codex_usage(
                    br#"{"rate_limit":{"primary_window":{"used_percent":100,"limit_window_seconds":18000,"reset_after_seconds":120}}}"#,
                    now,
                )
                .unwrap();
                record.account.quota = quota.quota.normalize(&record.account.quota).unwrap().0;
                assert!(
                    record
                        .account
                        .quota
                        .primary
                        .as_ref()
                        .unwrap()
                        .is_exhausted()
                );
            }
            secrets.save(&grant).unwrap();
            state.store().unwrap().upsert_account(record).unwrap();
        }
        let request = GatewayOAuthBindingRequest::Account(&selected);
        assert!(
            resolve_gateway_oauth_binding(&state, GatewayOAuthBindingRequest::Disabled)
                .await
                .unwrap()
                .is_none()
        );
        assert!(state.token_authority().is_empty());
        let profile = resolve_gateway_oauth_binding(&state, request)
            .await
            .unwrap()
            .unwrap();
        profile
            .attach(&state, |id, _| {
                assert_eq!(id, selected);
                Ok(())
            })
            .await
            .unwrap();
        {
            let mut store = state.store().unwrap();
            let mut row = store.account(&selected).unwrap().clone();
            row.account.enabled = false;
            store.upsert_account(row).unwrap();
        }
        assert!(
            resolve_gateway_oauth_binding(&state, request)
                .await
                .is_err()
        );
        assert!(state.token_authority().tokens(&alternative).await.is_none());
        secrets.delete(&selected).unwrap();
        secrets.delete(&alternative).unwrap();
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}
