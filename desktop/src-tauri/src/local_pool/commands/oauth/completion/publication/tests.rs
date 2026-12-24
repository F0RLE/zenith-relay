use super::*;
use crate::local_pool::{
    accounts::{NativeSecretBackend, credentials::CredentialStore, records::new_account_record},
    runtime::runtime_from_store,
    store::secret_store,
};
use zenith_relay_core::{
    accounts::{AccountAuthState, ReauthReason},
    providers::chatgpt::{SIWC_ISSUER, SiwcRegistration},
};

fn login(id: &str, generation: u64) -> StoredCodexCredentials {
    let registration = SiwcRegistration {
        client_id: "oaiapp_synthetic".into(),
        host_id: "synthetic-host".into(),
        issuer: SIWC_ISSUER.into(),
        subject: "synthetic-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: Some(generation),
        requires_reauthentication: false,
    };
    let now = current_time_ms();
    StoredCodexCredentials::new(
        id,
        format!("synthetic-access-{generation}"),
        Some(format!("synthetic-refresh-{generation}")),
        None,
        Some(now + 3_600_000),
        now,
        generation,
        None,
        Some(registration.identity_key()),
        Some(registration.subject.clone()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::Siwc)
    .with_siwc_registration(Some(registration))
    .unwrap()
}

fn record(credentials: &StoredCodexCredentials) -> LocalAccountRecord {
    let mut account = new_account_record(
        credentials,
        AccountAuthMode::OAuth,
        vec!["gpt-test".into()],
        0,
        current_time_ms(),
    )
    .unwrap();
    account.account.in_pool = true;
    account
}

fn reader(id: &str, generation: u64) -> (StoredCodexCredentials, LocalAccountRecord) {
    let now = current_time_ms();
    let credentials = StoredCodexCredentials::new(
        id,
        format!("synthetic-reader-{generation}"),
        Some("synthetic-refresh".into()),
        None,
        Some(now + 3_600_000),
        now,
        generation,
        None,
        Some("synthetic-workspace".into()),
        Some("synthetic-user".into()),
        None,
        Some("plus".into()),
        false,
    )
    .unwrap()
    .with_oauth_client_kind(OAuthClientKind::ExcelBps);
    let mut account = record(&credentials);
    account.account.in_pool = false;
    (credentials, account)
}

#[test]
fn reauthorization_requires_unchanged_authority_transport_and_scope() {
    let first = login("synthetic", 1);
    let next = login("synthetic", 2);
    let before = record(&first);
    let after = record(&next);
    let eligible = |account: &LocalAccountRecord, credentials: &StoredCodexCredentials| {
        same_route(&before, account, &first, credentials)
    };
    assert!(eligible(&after, &next));
    assert!(!eligible(&after, &first));
    assert!(!eligible(&after, &login("other", 2)));
    let mut changed = after.clone();
    changed.account.in_pool = false;
    assert!(!eligible(&changed, &next));
    let proxy = next.clone().with_proxy_route(None, true).unwrap();
    assert!(!eligible(&after, &proxy));
    let mut registration = next.siwc_registration().unwrap().clone();
    registration.host_id = "other-host".into();
    let moved = next
        .clone()
        .with_siwc_registration(Some(registration))
        .unwrap();
    assert!(!eligible(&after, &moved));
    let mut registration = next.siwc_registration().unwrap().clone();
    registration.scopes.push("extra".into());
    let extended = next.with_siwc_registration(Some(registration)).unwrap();
    assert!(!eligible(&after, &extended));
}

#[tokio::test]
async fn fenced_login_restores_only_the_existing_route_without_replacing_the_graph() {
    let root = crate::files::test_temp_root("oauth-existing-route");
    let state = DesktopState::open(root.clone()).unwrap();
    let id = format!("account_{}", uuid::Uuid::new_v4().simple());
    let reader_id = format!("reader_{}", uuid::Uuid::new_v4().simple());
    let store = CredentialStore::from_backend(NativeSecretBackend);
    let first = login(&id, 1);
    let (old_reader, old_record) = reader(&reader_id, 1);
    let mut before = record(&first);
    before.account.auth_state =
        AccountAuthState::RequiresReauth(ReauthReason::InvalidatedRefreshToken);
    store.save(&first).unwrap();
    store.save(&old_reader).unwrap();
    let group = AccountRouteGroup {
        selected_account_id: id.clone(),
        account_ids: vec![id.clone(), reader_id.clone()],
        notes_account_id: None,
    };
    {
        let mut inventory = state.store().unwrap();
        let mut settings = inventory.gateway().clone();
        settings.account_routes = vec![group.clone()];
        let automations = inventory.automations().clone();
        inventory
            .replace_account_routes(
                vec![before.clone(), old_record.clone()],
                settings,
                automations,
            )
            .unwrap();
    }
    let runtime = runtime_from_store(&state).await.unwrap();
    state.gateway.start(runtime.clone(), 0).await.unwrap();
    let available = || {
        runtime
            .candidate_runtime_order()
            .iter()
            .find(|row| row.candidate_id == id)
            .unwrap()
            .available
    };
    assert!(!available());
    let (new_reader, new_record) = reader(&reader_id, 2);
    assert!(same_route(
        &old_record,
        &new_record,
        &old_reader,
        &new_reader
    ));
    assert!(runtime.fence_candidate_dispatch(&reader_id).is_none());
    store.save(&new_reader).unwrap();
    state
        .store()
        .unwrap()
        .upsert_account(new_record.clone())
        .unwrap();
    assert_eq!(
        publish(&state, &runtime, &new_record, Some(&group), false).await,
        Some("linked_reader")
    );
    assert!(
        !available(),
        "a reader login cannot revive the selected route"
    );
    let fence = runtime.fence_candidate_dispatch(&id).unwrap();
    let next = login(&id, 2);
    let after = record(&next);
    assert!(same_route(&before, &after, &first, &next));
    store.save(&next).unwrap();
    state
        .store()
        .unwrap()
        .upsert_account(after.clone())
        .unwrap();
    state
        .token_authority()
        .register_if_newer(&id, next.to_token_set().unwrap(), after.account.auth_state)
        .await
        .unwrap();
    assert_eq!(publish(&state, &runtime, &after, None, true).await, None);
    assert_eq!(
        publish(&state, &runtime, &after, Some(&group), false).await,
        None
    );
    assert_eq!(
        publish(&state, &runtime, &before, Some(&group), true).await,
        None
    );
    assert_eq!(
        publish(&state, &runtime, &after, Some(&group), true).await,
        Some("existing_route")
    );
    drop(fence);
    assert!(available());
    assert!(Arc::ptr_eq(
        &runtime,
        &state.gateway.runtime().await.unwrap()
    ));
    state.gateway.stop().await;
    drop(runtime);
    store.delete(&reader_id).unwrap();
    store.delete(&id).unwrap();
    for key in state
        .store()
        .unwrap()
        .keys()
        .iter()
        .filter(|key| key.system)
    {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
