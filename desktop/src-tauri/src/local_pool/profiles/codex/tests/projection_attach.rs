use super::*;

#[test]
fn account_reattach_reads_undo_once_and_only_forks_for_a_change() {
    let (root, home, backups) = profile_dirs("account-undo-reuse");
    let config_path = home.join(CONFIG_FILE);
    let auth_path = home.join(AUTH_FILE);
    let original_config = "model_provider = 'openai'\nmodel = 'native-model'\n";
    let original_auth = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"original"}}"#;
    fs::write(&config_path, original_config).unwrap();
    fs::write(&auth_path, original_auth).unwrap();
    let secrets = SwitchFaultSecrets::default();
    let attach = |token| {
        let tokens = TokenSet::new(token, None, None, None, 1, 1).unwrap();
        attach_account_with(&home, &backups, "account", &tokens, "provider", &secrets)
    };
    attach("first").unwrap();
    let path = account_backup_for_profile(&home, &backups)
        .unwrap()
        .unwrap();
    let projection_ref = || {
        read_account_backup(&path)
            .unwrap()
            .projection_secret_ref
            .unwrap()
    };
    let original_ref = projection_ref();

    attach("second").unwrap();
    assert_eq!(projection_ref(), original_ref);
    assert_eq!(secrets.loads_of(&original_ref), 1);

    // Older account projections could retain root routing settings.
    let mut record: Value =
        serde_json::from_str(&secrets.memory.load(&original_ref).unwrap().unwrap()).unwrap();
    record["config_after"] = json!(original_config);
    let legacy_record = record.to_string();
    secrets.memory.save(&original_ref, &legacy_record).unwrap();
    fs::write(&config_path, original_config).unwrap();
    let auth_before_upgrade = fs::read(&auth_path).unwrap();
    *secrets.fail_projection_save.lock().unwrap() = true;

    let error = attach("third").unwrap_err();
    assert_eq!(error.code, ErrorCode::SecretStoreUnavailable);
    assert_eq!(secrets.loads_of(&original_ref), 2);
    assert_eq!(projection_ref(), original_ref);
    assert_eq!(
        secrets.memory.load(&original_ref).unwrap(),
        Some(legacy_record)
    );
    assert_eq!(fs::read_to_string(&config_path).unwrap(), original_config);
    assert_eq!(fs::read(&auth_path).unwrap(), auth_before_upgrade);

    attach("third").unwrap();
    assert_ne!(projection_ref(), original_ref);
    assert_eq!(secrets.loads_of(&original_ref), 3);
    assert!(secrets.memory.load(&original_ref).unwrap().is_none());
    restore_account_with(&home, &backups, &secrets).unwrap();
    assert_eq!(fs::read_to_string(&config_path).unwrap(), original_config);
    let auth: Value =
        zenith_relay_core::bounded_json::from_slice(&fs::read(&auth_path).unwrap()).unwrap();
    assert_eq!(auth["tokens"]["access_token"], "original");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn initial_local_attach_does_not_reload_the_new_undo_record() {
    let (root, home, backups) = profile_dirs("local-undo-write");
    let secrets = SwitchFaultSecrets::default();
    attach_with(
        &home,
        &backups,
        "http://127.0.0.1:14998/v1",
        "fixture-key",
        &secrets,
    )
    .unwrap();
    let backup = local_backup(&home, &backups).unwrap().unwrap();
    assert_eq!(
        secrets.loads_of(backup.projection_secret_ref.as_deref().unwrap()),
        0
    );
    restore_with(&home, &backups, &secrets).unwrap();
    assert!(!home.join(CONFIG_FILE).exists());
    fs::remove_dir_all(root).unwrap();
}
