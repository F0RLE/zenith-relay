use super::save_model_settings;
use crate::local_pool::{error::ErrorCode, store::LocalPoolStore};

#[test]
fn model_settings_apply_the_saved_values_and_skip_unchanged_updates() {
    let root = crate::files::test_temp_root("model-settings");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();

    save_model_settings(
        &mut store,
        |_, gateway| {
            gateway.hidden_models = vec![" test-model ".into()];
            Ok(())
        },
        |gateway| {
            assert_eq!(gateway.hidden_models, ["test-model"]);
            Ok(())
        },
    )
    .unwrap();

    save_model_settings(
        &mut store,
        |_, gateway| {
            gateway.hidden_models = vec!["test-model".into()];
            Ok(())
        },
        |_| panic!("unchanged settings must not reach the runtime"),
    )
    .unwrap();

    drop(store);
    let reopened = LocalPoolStore::open(root.clone()).unwrap();
    assert_eq!(reopened.gateway().hidden_models, ["test-model"]);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejected_model_settings_restore_persistent_and_in_memory_values() {
    let root = crate::files::test_temp_root("model-settings-rollback");
    let mut store = LocalPoolStore::open(root.clone()).unwrap();
    let before = store.gateway().clone();
    let database = store.database();
    let saved_before = database.state_json("gateway").unwrap();

    let error = save_model_settings(
        &mut store,
        |_, gateway| {
            gateway.model_display_order = vec!["test-model".into()];
            Ok(())
        },
        |gateway| {
            assert_eq!(gateway.model_display_order, ["test-model"]);
            assert_ne!(database.state_json("gateway").unwrap(), saved_before);
            Err(zenith_relay_core::Error::Validation(
                "synthetic runtime rejection".into(),
            ))
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(error.message.contains("synthetic runtime rejection"));
    assert_eq!(store.gateway(), &before);
    assert_eq!(database.state_json("gateway").unwrap(), saved_before);

    drop(database);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
