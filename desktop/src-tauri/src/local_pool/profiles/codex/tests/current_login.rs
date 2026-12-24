use super::*;
use crate::launcher::settings::Application;

const BASE: &str = "http://127.0.0.1:14998/v1";
const AUTH: &str = r#"{ "tokens":{"account_id":"account","access_token":"access","id_token":"identity","refresh_token":"refresh"},"other":true }"#;

#[test]
fn current_login_keeps_auth_and_reverses_only_its_config() {
    let (root, home, backups) = profile_dirs("current-login");
    let secrets = MemorySecrets::default();
    let config = "model_provider = \"openai\"\n";
    fs::write(home.join(CONFIG_FILE), config).unwrap();
    fs::write(home.join(AUTH_FILE), AUTH).unwrap();
    for _ in 0..2 {
        let mut login = current_login(&home, &backups).unwrap();
        assert!(login.matches("account", "access"));
        assert!(!login.matches("account", "different"));
        assert!(!login.matches("different", "access"));
        login.matching_import_id = Some("partial".into());
        switch_to_local_with(
            &home,
            &backups,
            Application::Chatgpt.pool_key_id(),
            BASE,
            "local-key",
            LocalAttachOptions {
                current_login: Some(&login),
                rebase_newer_login: true,
                ..Default::default()
            },
            &secrets,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(home.join(AUTH_FILE)).unwrap(), AUTH);
        assert!(profile_bindings(&home, &backups).unwrap()[0].active);
        let voice = voice_login(&home, &backups, BASE).unwrap();
        assert_eq!(voice.account, "account");
        assert_eq!(voice.matching_import_id.as_deref(), Some("partial"));
        assert!(voice_login(&home, &backups, "http://127.0.0.1:1/v1").is_err());
        let stored = fs::read_to_string(backup_path(&backups)).unwrap();
        assert!(!stored.contains("identity"));
        assert!(!stored.contains("local-key"));
    }
    let refreshed = AUTH.replace("\"access\"", "\"rotated\"");
    fs::write(home.join(AUTH_FILE), &refreshed).unwrap();
    assert_eq!(
        voice_login(&home, &backups, BASE).unwrap().access,
        "rotated"
    );
    let changed = refreshed.replace("\"account\"", "\"other-account\"");
    fs::write(home.join(AUTH_FILE), &changed).unwrap();
    assert!(voice_login(&home, &backups, BASE).is_err());
    restore_with(&home, &backups, &secrets).unwrap();
    assert_eq!(fs::read_to_string(home.join(AUTH_FILE)).unwrap(), changed);
    assert_eq!(fs::read_to_string(home.join(CONFIG_FILE)).unwrap(), config);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn current_login_rejects_missing_incomplete_or_replaced_sign_in() {
    let (root, home, backups) = profile_dirs("current-login-invalid");
    assert!(current_login(&home, &backups).is_err());
    for auth in [
        auth_content("local-key"),
        AUTH.replace("id_token", "absent"),
        AUTH.replace("refresh_token", "absent"),
        AUTH.replace("\"refresh\"", "\"__missing_refresh_token__\""),
    ] {
        fs::write(home.join(AUTH_FILE), auth).unwrap();
        assert!(current_login(&home, &backups).is_err());
    }
    fs::write(home.join(AUTH_FILE), AUTH).unwrap();
    let login = current_login(&home, &backups).unwrap();
    let other = AUTH.replace("\"account\"", "\"other-account\"");
    fs::write(home.join(AUTH_FILE), &other).unwrap();
    assert!(
        switch_to_local_with(
            &home,
            &backups,
            Application::Chatgpt.pool_key_id(),
            BASE,
            "local-key",
            LocalAttachOptions {
                current_login: Some(&login),
                ..Default::default()
            },
            &MemorySecrets::default(),
        )
        .is_err()
    );
    assert!(!home.join(CONFIG_FILE).exists());
    assert_eq!(fs::read_to_string(home.join(AUTH_FILE)).unwrap(), other);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn current_login_refuses_custom_voice_routes_without_replacing_them() {
    let (root, home, backups) = profile_dirs("current-login-voice-conflict");
    let config = "experimental_realtime_ws_base_url = \"wss://example.invalid\"\n";
    fs::write(home.join(CONFIG_FILE), config).unwrap();
    fs::write(home.join(AUTH_FILE), AUTH).unwrap();
    let login = current_login(&home, &backups).unwrap();
    let result = switch_to_local_with(
        &home,
        &backups,
        Application::Chatgpt.pool_key_id(),
        BASE,
        "local-key",
        LocalAttachOptions {
            current_login: Some(&login),
            ..Default::default()
        },
        &MemorySecrets::default(),
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(fs::read_to_string(home.join(CONFIG_FILE)).unwrap(), config);
    assert_eq!(fs::read_to_string(home.join(AUTH_FILE)).unwrap(), AUTH);
    assert!(!backup_path(&backups).exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn current_login_keeps_managed_ownership_when_switching_from_direct_to_pool() {
    let (root, home, backups) = profile_dirs("current-login-from-direct");
    let secrets = MemorySecrets::default();
    let tokens = TokenSet::new(
        "access",
        Some("refresh".into()),
        Some("id-token".into()),
        Some(60_000),
        1,
        1,
    )
    .unwrap();
    switch_to_account_with(&home, &backups, "saved", &tokens, "provider", &secrets).unwrap();
    let login = current_login(&home, &backups).unwrap();
    assert_eq!(login.managed_account_id.as_deref(), Some("saved"));
    switch_to_local_with(
        &home,
        &backups,
        Application::Chatgpt.pool_key_id(),
        BASE,
        "local-key",
        LocalAttachOptions {
            current_login: Some(&login),
            bound_oauth: Some(BoundOAuthProfile {
                account_id: "saved",
                tokens: &tokens,
                provider_account_id: "provider",
            }),
            ..Default::default()
        },
        &secrets,
    )
    .unwrap();
    let voice = voice_login(&home, &backups, BASE).unwrap();
    assert_eq!(voice.managed_id.as_deref(), Some("saved"));
    fs::write(
        home.join(AUTH_FILE),
        AUTH.replace("\"access\"", "\"other\""),
    )
    .unwrap();
    assert!(current_login(&home, &backups).is_err());
    fs::remove_dir_all(root).unwrap();
}
