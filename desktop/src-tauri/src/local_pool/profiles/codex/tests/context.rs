use super::super::context;
use super::*;

#[test]
fn context_policy_always_removes_both_keys() {
    let (root, home, backups) = profile_dirs("independent-context-policy");
    fs::write(
        home.join(CONFIG_FILE),
        "model_context_window = 200000\nmodel_auto_compact_token_limit = 190000\n",
    )
    .unwrap();
    context::sync_context_policy(&home, &backups).unwrap();
    let current = parse_config(&fs::read_to_string(home.join(CONFIG_FILE)).unwrap()).unwrap();
    assert!(current.get("model_context_window").is_none());
    assert!(current.get("model_auto_compact_token_limit").is_none());
    assert!(backups.join("codex-context-overrides.json").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn context_policy_removes_only_active_overrides_and_restores_previous_values() {
    let (root, home, backups) = profile_dirs("context-policy-restore");
    let original = concat!(
        "profile = 'active'\nmodel_context_window = 200000\nmodel_auto_compact_token_limit = 190000\n",
        "[profiles.active]\nmodel_context_window = 128000\nmodel_auto_compact_token_limit = 110000\n",
        "[profiles.other]\nmodel_context_window = 64000\n"
    );
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    sync_context_overrides(&home, &backups, true).unwrap();
    let mut active = parse_config(&fs::read_to_string(home.join(CONFIG_FILE)).unwrap()).unwrap();
    assert!(active.get("model_context_window").is_none());
    assert!(
        active["profiles"]["active"]
            .get("model_context_window")
            .is_none()
    );
    assert_eq!(
        active["profiles"]["other"]["model_context_window"].as_integer(),
        Some(64000)
    );
    // Newer user values must survive a return to client-owned settings.
    active["model_context_window"] = value(180000);
    active["profiles"]["active"]["model_auto_compact_token_limit"] = value(105000);
    fs::write(home.join(CONFIG_FILE), active.to_string()).unwrap();
    let config_before = fs::read(home.join(CONFIG_FILE)).unwrap();
    let undo_before = fs::read(backups.join("codex-context-overrides.json")).unwrap();
    for _ in 0..2 {
        let change = context::sync_context_policy(&home, &backups).unwrap();
        assert_eq!(fs::read(home.join(CONFIG_FILE)).unwrap(), config_before);
        change.rollback().unwrap();
        assert_eq!(fs::read(home.join(CONFIG_FILE)).unwrap(), config_before);
        assert_eq!(
            fs::read(backups.join("codex-context-overrides.json")).unwrap(),
            undo_before
        );
    }
    sync_context_overrides(&home, &backups, false).unwrap();
    let restored = parse_config(&fs::read_to_string(home.join(CONFIG_FILE)).unwrap()).unwrap();
    assert_eq!(restored["model_context_window"].as_integer(), Some(180000));
    assert_eq!(
        restored["model_auto_compact_token_limit"].as_integer(),
        Some(190000)
    );
    assert_eq!(
        restored["profiles"]["active"]["model_context_window"].as_integer(),
        Some(128000)
    );
    assert_eq!(
        restored["profiles"]["active"]["model_auto_compact_token_limit"].as_integer(),
        Some(105000)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn context_restore_honors_legacy_defaults_and_partial_ownership() {
    let (root, home, backups) = profile_dirs("context-legacy-undo");
    fs::create_dir_all(&backups).unwrap();
    fs::write(
        home.join(CONFIG_FILE),
        "profile = 'active'\nmodel_auto_compact_token_limit = 185000\n[profiles.active]\n",
    )
    .unwrap();
    let undo = backups.join("codex-context-overrides.json");
    fs::write(
        &undo,
        json!({
            "profile_dir": portable_path_string(&fs::canonicalize(&home).unwrap()),
            "scopes": [
                {"profile": null, "window": 200000, "compact": 190000},
                {"profile": "active", "window": 128000, "window_managed": false, "compact": 110000}
            ],
        })
        .to_string(),
    )
    .unwrap();

    sync_context_overrides(&home, &backups, false).unwrap();

    let restored = parse_config(&fs::read_to_string(home.join(CONFIG_FILE)).unwrap()).unwrap();
    assert_eq!(restored["model_context_window"].as_integer(), Some(200000));
    assert_eq!(
        restored["model_auto_compact_token_limit"].as_integer(),
        Some(185000)
    );
    let active = &restored["profiles"]["active"];
    assert!(active.get("model_context_window").is_none());
    assert_eq!(
        active["model_auto_compact_token_limit"].as_integer(),
        Some(110000)
    );
    assert!(!undo.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn context_change_rollback_restores_exact_config_and_undo_state() {
    let (root, home, backups) = profile_dirs("context-policy-rollback");
    let original = "# user comment\nmodel_context_window = 200000\n";
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    let change = sync_context_overrides(&home, &backups, true).unwrap();
    change.rollback().unwrap();
    assert_eq!(
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
        original
    );
    assert!(!backups.join("codex-context-overrides.json").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_profile_attach_can_restore_the_preceding_context_change() {
    let (root, home, backups) = profile_dirs("context-policy-attach-failure");
    let original = "# user comment\nmodel_context_window = 200000\n";
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    let change = sync_context_overrides(&home, &backups, true).unwrap();
    assert!(
        attach_with_catalog_for_test(
            &home,
            &backups,
            "http://127.0.0.1:14998/v1",
            "zlr_key",
            "{\"models\":[]}",
            &MemorySecrets::default(),
        )
        .is_err()
    );
    change.rollback().unwrap();
    assert_eq!(
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
        original
    );
    assert!(!backups.join("codex-context-overrides.json").exists());
    assert!(profile_bindings(&home, &backups).unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn client_context_without_undo_does_not_create_or_modify_config() {
    let (root, home, backups) = profile_dirs("context-policy-client");
    sync_context_overrides(&home, &backups, false).unwrap();
    assert!(!home.join(CONFIG_FILE).exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn client_mode_recovers_when_context_removal_was_interrupted_after_saving_undo() {
    let (root, home, backups) = profile_dirs("context-policy-interrupted");
    let original = "model_context_window = 200000\nmodel_auto_compact_token_limit = 190000\n";
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    sync_context_overrides(&home, &backups, true).unwrap();
    // Recreate an interruption after durable undo, before the config replacement.
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    sync_context_overrides(&home, &backups, false).unwrap();
    let restored = parse_config(&fs::read_to_string(home.join(CONFIG_FILE)).unwrap()).unwrap();
    assert_eq!(restored["model_context_window"].as_integer(), Some(200000));
    assert_eq!(
        restored["model_auto_compact_token_limit"].as_integer(),
        Some(190000)
    );
    assert!(!backups.join("codex-context-overrides.json").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_catalog_policy_applies_after_native_normalization_and_can_return_to_client() {
    let (root, home, backups) = profile_dirs("context-catalog-policy");
    let mut native = routed_codex_catalog_entry(None, "gpt-native", 1, Some(128000));
    native["slug"] = json!("gpt-native");
    native["context_window"] = json!(64000);
    native["max_context_window"] = json!(128000);
    let document = json!({
        "models": [native],
        "relay_model_context_policies": {
            "gpt-native": {"mode": "custom", "tokens": 1000000}
        },
        "relay_context_limits": { "gpt-native": {"context": 128000, "input": 100000, "output": 32000} }
    });
    let fixture = document.to_string();
    let managed = catalog::build_managed_model_catalog(
        &home,
        None,
        None,
        CodexCatalog::from_fixture_json(&fixture).unwrap(),
    )
    .unwrap();
    assert_eq!(managed[0]["context_window"], 128000);
    assert_eq!(managed[0]["auto_compact_token_limit"], 96000);
    let refreshed = catalog::build_managed_model_catalog_for_refresh(
        &home,
        None,
        Some(b"{\"models\":[]}"),
        CodexCatalog::from_fixture_json(&fixture).unwrap(),
    )
    .unwrap();
    let refreshed: Value = serde_json::from_str(&refreshed).unwrap();
    assert_eq!(refreshed, json!({"models":managed}));
    let original = "model_context_window = 200000\nmodel_auto_compact_token_limit = 190000\n";
    fs::write(home.join(CONFIG_FILE), original).unwrap();
    let secrets = MemorySecrets::default();
    // The host applies the context change before committing a new profile.
    sync_context_overrides(&home, &backups, true).unwrap();
    attach_with_catalog_for_test(
        &home,
        &backups,
        "http://127.0.0.1:14998/v1",
        "zlr_key",
        &fixture,
        &secrets,
    )
    .unwrap();
    restore_with(&home, &backups, &secrets).unwrap();
    assert_eq!(
        fs::read_to_string(home.join(CONFIG_FILE)).unwrap(),
        original
    );
    assert!(!backups.join("codex-context-overrides.json").exists());
    fs::remove_dir_all(root).unwrap();
}
