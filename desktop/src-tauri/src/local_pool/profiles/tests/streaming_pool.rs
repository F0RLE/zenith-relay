use super::*;
use crate::launcher::settings::Application;
use crate::local_pool::{
    models::synthetic_responses_source,
    runtime::runtime_from_store,
    store::{gateway_keys::ManagedGatewayKey, secret_store},
};

#[tokio::test]
async fn streaming_pool_profiles_exclude_a_source_with_a_missing_assigned_proxy() {
    let root = crate::files::test_temp_root("streaming-profile-proxy");
    let state = DesktopState::open(root.clone()).unwrap();
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let mut source = synthetic_responses_source();
    source.secret_ref = format!("source:test-profile-{unique}");
    source.proxy_id = Some(format!("missing-{unique}"));
    secret_store::save(&source.secret_ref, "synthetic-upstream-key").unwrap();
    let mut results = Vec::new();
    for proxy_id in [source.proxy_id.clone(), None] {
        source.proxy_id = proxy_id;
        state
            .store()
            .unwrap()
            .upsert_source(source.clone())
            .unwrap();
        let runtime = runtime_from_store(&state).await.unwrap();
        state.gateway.start(runtime, 0).await.unwrap();
        let (_, runtime) = state.gateway.connection().await.unwrap();
        let key = ManagedGatewayKey::Application(Application::Opencode)
            .ensure(&state)
            .unwrap();
        let models = streaming_pool_models(&state, runtime, &key.record, &key.secret)
            .await
            .unwrap();
        results.push(models.into_iter().map(|model| model.id).collect::<Vec<_>>());
        state.gateway.stop().await;
    }
    secret_store::delete(&source.secret_ref).unwrap();
    for key in state.store().unwrap().keys() {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
    assert!(results[0].is_empty());
    assert_eq!(results[1], ["model-a"]);
}
