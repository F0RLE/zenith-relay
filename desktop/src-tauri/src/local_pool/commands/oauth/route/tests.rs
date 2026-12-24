use super::super::tests::native_checkpoint;
use super::*;
use crate::local_pool::accounts::records::new_account_record;
use zenith_relay_core::accounts::AccountAuthMode;

fn grant(id: &str) -> StoredCodexCredentials {
    native_checkpoint("workspace", Some("user"), "user@example.test")
        .to_credentials(id, 1)
        .unwrap()
}

#[test]
fn manual_route_context_neither_requests_notes_nor_accepts_two_sources() {
    assert_eq!(
        sign_in_source(None, Some("card".into())).unwrap(),
        (false, Some("card".into()))
    );
    let automatic = || {
        Some(AutomaticLoginRequest::Route {
            notes_account_id: "card".into(),
        })
    };
    assert_eq!(
        sign_in_source(automatic(), None).unwrap(),
        (true, Some("card".into()))
    );
    assert!(sign_in_source(automatic(), Some("another".into())).is_err());
    assert!(sign_in_source(None, Some(" ".into())).is_err());
}

#[test]
fn new_method_inherits_only_verified_network_settings_not_another_grant() {
    let settings = GatewaySettings::default();
    let mut checkpoint = native_checkpoint("workspace", Some("user"), "user@example.test");
    checkpoint.client_kind = OAuthClientKind::ExcelBps;
    checkpoint.access_token = "different-access".into();
    checkpoint.refresh_token = Some("different-refresh".into());
    let new = checkpoint.to_credentials("account_new", 1).unwrap();
    let url = "http://demo:fixture@proxy.example.test:8888/";
    for (individual, bypass) in [(Some(url), false), (None, true), (None, false)] {
        let original = grant("account_source")
            .with_proxy_route(individual.map(str::to_owned), bypass)
            .unwrap();
        let route = SignInRoute::saved(&settings, &original).unwrap();
        let inherited = route.inherit(new.clone(), |_| Ok(())).unwrap();
        let expected = new
            .clone()
            .with_proxy_route(individual.map(str::to_owned), bypass)
            .unwrap();
        assert!(inherited.matches_snapshot(&expected));
        assert_eq!(route.url(), individual);
        if individual.is_some() || bypass {
            let result = route.inherit(new.clone(), |_| {
                Err(LocalPoolError::new(ErrorCode::Conflict, "different owner"))
            });
            assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
        }
    }
    let common = SignInRoute::new(&settings, Some(url.into()), Mode::Common).unwrap();
    let dynamic = common
        .inherit(new.clone(), |_| panic!("not a copy"))
        .unwrap();
    assert!(dynamic.matches_snapshot(&new));
    let explicit = SignInRoute::new(&settings, Some(url.into()), Mode::Explicit).unwrap();
    assert_eq!(explicit.explicit_url(false), Some(url));
    assert_eq!(explicit.explicit_url(true), None);
    assert_ne!(common.digest(), explicit.digest());
}

#[test]
fn required_account_proxy_rejects_an_empty_route_in_every_sign_in_mode() {
    let settings = GatewaySettings {
        account_proxy_required: true,
        ..Default::default()
    };
    for (mode, label) in [
        (Mode::Account, "account"),
        (Mode::Common, "common"),
        (Mode::Direct, "direct"),
        (Mode::Explicit, "explicit"),
    ] {
        let error = SignInRoute::new(&settings, None, mode).err().unwrap();
        assert_eq!(error.code, ErrorCode::InvalidState, "{label}");
    }
    assert!(
        SignInRoute::new(
            &settings,
            Some("http://127.0.0.1:8888".into()),
            Mode::Common
        )
        .is_ok()
    );
}

#[tokio::test]
async fn adding_codex_pins_the_linked_excel_revision_during_sign_in() {
    use crate::local_pool::{
        models::AccountRouteGroup,
        refresh::tests::{cleanup, state},
    };
    let state = state();
    let record = |id, kind| {
        let mut row = new_account_record(&grant(id), AccountAuthMode::OAuth, vec![], 0, 1).unwrap();
        row.oauth_client_kind = Some(kind);
        row
    };
    let siwc = record("account_siwc", OAuthClientKind::Siwc);
    let mut excel = record("account_excel", OAuthClientKind::ExcelBps);
    let settings = GatewaySettings {
        account_routes: vec![AccountRouteGroup {
            account_ids: vec![siwc.account.id.clone(), excel.account.id.clone()],
            selected_account_id: siwc.account.id.clone(),
            notes_account_id: None,
        }],
        ..Default::default()
    };
    let route = SignInRoute::new(&settings, None, Mode::Common).unwrap();
    let digest = |peer| {
        state
            .store()
            .unwrap()
            .replace_account_routes(
                vec![siwc.clone(), peer],
                settings.clone(),
                Default::default(),
            )
            .unwrap();
        route
            .binding(
                &state,
                OAuthClientKind::Codex,
                None,
                Some(&siwc.account.id),
                None,
                None,
            )
            .unwrap()
    };
    let before = digest(excel.clone());
    excel.account.token_generation += 1;
    assert_ne!(before, digest(excel));
    cleanup(state).await;
}

#[tokio::test]
async fn resume_and_exchange_reject_route_drift_and_missing_credentials() {
    let root = crate::files::test_temp_root("oauth-route-binding");
    let state = DesktopState::open(root.clone()).unwrap();
    let id = format!("account_{}", uuid::Uuid::new_v4().simple());
    let saved = grant(&id)
        .with_proxy_url(Some("http://127.0.0.1:8888".into()))
        .unwrap();
    let store = CredentialStore::from_backend(NativeSecretBackend);
    store.save(&saved).unwrap();
    let record = new_account_record(&saved, AccountAuthMode::OAuth, Vec::new(), 0, 1).unwrap();
    state.store().unwrap().upsert_account(record).unwrap();
    let route = SignInRoute::resolve(&state, Some(&id), None).unwrap();
    let oauth =
        CodexOAuthClient::new_with_proxy_for_kind(OAuthClientKind::ExcelBps, route.proxy.as_ref())
            .unwrap();
    let flow = state.oauth_flow();
    let start = flow
        .start_for_account_on_route(
            &oauth,
            None,
            None,
            Some(&id),
            route
                .binding(
                    &state,
                    OAuthClientKind::ExcelBps,
                    None,
                    Some(&id),
                    None,
                    None,
                )
                .unwrap(),
        )
        .await
        .unwrap();
    let resumed = flow.resume(&start.login_id).await.unwrap();
    assert!(SignInRoute::for_attempt(&state, &resumed).is_ok());
    let direct = saved.with_proxy_route(None, true).unwrap();
    store.save(&direct).unwrap();
    assert!(matches!(
        SignInRoute::for_attempt(&state, &resumed),
        Err(error) if error.code == ErrorCode::Conflict
    ));
    let failed = super::super::complete_oauth(&start.login_id, &state).await;
    assert_eq!(failed.unwrap_err().code, ErrorCode::Conflict);
    let mut settings = state.store().unwrap().gateway().clone();
    settings.account_proxy_required = true;
    assert!(SignInRoute::saved(&settings, &direct).is_err());
    store.delete(&id).unwrap();
    assert!(matches!(
        SignInRoute::resolve(&state, Some(&id), None),
        Err(error) if error.code == ErrorCode::NotFound
    ));
    flow.cancel(&start.login_id).await.unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
