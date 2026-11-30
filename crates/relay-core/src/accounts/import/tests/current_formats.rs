use super::*;
use crate::providers::chatgpt::{BASIS_POINTS_OAUTH_CLIENT_ID, CODEX_OAUTH_CLIENT_ID};
use serde_json::json;

#[test]
fn reads_sub2api_export_without_header_and_in_data_envelopes() {
    let exported = json!({
        "exported_at": "2026-11-28T00:00:00Z",
        "proxies": [{"proxy_key": "synthetic-proxy", "password": "synthetic-proxy-secret"}],
        "accounts": [
            {"name": "OpenAI", "platform": "openai", "type": "oauth",
                "proxy_key": "synthetic-proxy", "concurrency": 2, "priority": 1,
                "credentials": {"access_token": ACCESS, "chatgpt_account_id": "acct_sub2api"}},
            {"name": "Other", "platform": "anthropic", "type": "oauth",
                "credentials": {"access_token": "synthetic-other-token"}}
        ],
    });
    let mut legacy = exported.clone();
    legacy["type"] = json!("sub2api-bundle");
    legacy["version"] = json!(0);
    for payload in [exported, legacy] {
        for document in [
            payload.clone(),
            json!({"code": 0, "message": "success", "data": payload}),
        ] {
            let parsed = parse_import(&document.to_string(), None, &[]).unwrap();
            assert_eq!(parsed.preview.format, ImportFormat::PortableAccountBundleV1);
            assert_eq!(parsed.items.len(), 1);
            assert_eq!(parsed.items[0].account_id.as_deref(), Some("acct_sub2api"));
            assert!(parsed.items[0].bundle_proxy_url().is_none());
            assert_eq!(
                parsed.preview.warnings,
                vec![ImportWarning::count(ImportWarningCode::ProxiesIgnored, 1)]
            );
            assert_eq!(
                parsed.preview.rows[1].error.as_ref().unwrap().code,
                ImportIssueCode::UnsupportedValue
            );
        }
    }
    for kind in ["sub2api-data", "sub2api-bundle"] {
        let future = json!({"data": {"type": kind, "version": 2, "accounts": []}});
        assert_eq!(
            parse_import(&future.to_string(), None, &[])
                .unwrap_err()
                .code,
            ImportErrorCode::UnsupportedBundleVersion
        );
    }
}

#[test]
fn nine_router_backup_or_export_uses_only_codex_oauth() {
    let codex = json!({
        "id": "synthetic-9router-id", "provider": "codex", "authType": "oauth",
        "isActive": false, "name": "Operator account", "accessToken": ACCESS, "refreshToken": REFRESH,
        "providerSpecificData": {"chatgptAccountId": "acct_nine_router", "chatgptPlanType": "plus"}
    });
    let mut claude = codex.clone();
    claude["provider"] = json!("claude");
    let mixed = json!({
        "settings": {"password": "synthetic-other-password"},
        "apiKeys": [{"key": "synthetic-relay-key"}],
        "providerConnections": [
            codex.clone(), claude.clone(),
            {"provider": "codex", "authType": "apikey", "apiKey": API_KEY},
            {"authType": "oauth", "accessToken": "synthetic-unknown-provider"},
            {"provider": "codex", "authType": "oauth", "accessToken": ACCESS,
                "oauth_client_kind": "excel_bps"}
        ]
    });
    let parsed = parse_import(&mixed.to_string(), None, &[]).unwrap();
    assert_eq!(parsed.preview.format, ImportFormat::NineRouterBackup);
    assert_eq!(parsed.preview.rows.len(), 5);
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(
        parsed.items[0].account_id.as_deref(),
        Some("acct_nine_router")
    );
    assert_eq!(parsed.preview.rows[0].source_name, "nine_router_backup");
    assert_eq!(
        parsed.preview.rows[0].oauth_client_kind,
        Some(OAuthClientKind::Codex)
    );
    assert!(parsed.preview.rows[1..].iter().all(|row| {
        !row.selectable
            && row
                .error
                .as_ref()
                .is_some_and(|error| error.code == ImportIssueCode::UnsupportedValue)
    }));
    let preview = serde_json::to_string(&parsed.preview).unwrap();
    for secret in [
        ACCESS,
        REFRESH,
        API_KEY,
        "synthetic-other-password",
        "synthetic-relay-key",
    ] {
        assert!(!preview.contains(secret));
    }
    let batch = combine_import_documents(&[mixed.to_string(), claude.to_string()]).unwrap();
    let parsed = parse_import(&batch, None, &[]).unwrap();
    assert_eq!(parsed.preview.rows.len(), 6);
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(
        parse_import(&codex.to_string(), None, &[])
            .unwrap()
            .items
            .len(),
        1
    );
}

#[test]
fn codex_auth_json_reads_workspace_and_rejects_explicit_provenance_conflicts() {
    let auth = json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "access_token": ACCESS, "refresh_token": REFRESH, "id_token": ID,
            "account_id": "selected-workspace", "login_owner_id": "synthetic-login-owner",
            "oauth_provenance": {"issuer": "https://auth.openai.com", "client_id": CODEX_OAUTH_CLIENT_ID}
        },
    });
    let parsed = parse_import(&auth.to_string(), None, &[]).unwrap();
    assert_eq!(
        parsed.items[0].account_id.as_deref(),
        Some("selected-workspace")
    );
    assert_eq!(
        parsed.items[0].secrets().oauth_client_kind(),
        Some(OAuthClientKind::Codex)
    );
    for (field, value) in [
        ("issuer", json!("https://foreign.example.test")),
        ("client_id", json!("synthetic-other-client")),
    ] {
        let mut other = auth.clone();
        other["tokens"]["oauth_provenance"][field] = value;
        let parsed = parse_import(&other.to_string(), None, &[]).unwrap();
        assert!(parsed.items.is_empty());
        assert_eq!(
            parsed.preview.rows[0].error.as_ref().unwrap().code,
            ImportIssueCode::UnsupportedValue
        );
    }
    for (field, value) in [
        ("client_id", BASIS_POINTS_OAUTH_CLIENT_ID),
        ("account_id", "conflicting-workspace"),
    ] {
        let mut other = auth.clone();
        other[field] = json!(value);
        let parsed = parse_import(&other.to_string(), None, &[]).unwrap();
        assert!(parsed.items.is_empty());
        assert_eq!(
            parsed.preview.rows[0].error.as_ref().unwrap().code,
            ImportIssueCode::AmbiguousCredentials
        );
    }
}

#[test]
fn codex_external_tokens_do_not_imply_a_refresh_grant() {
    let auth = json!({
        "auth_mode": "chatgptAuthTokens", "OPENAI_API_KEY": null,
        "tokens": {"access_token": ACCESS, "refresh_token": "", "account_id": "selected-workspace"}
    });
    let parsed = parse_import(&auth.to_string(), None, &[]).unwrap();
    assert_eq!(
        parsed.preview.rows[0].auth_mode,
        ImportAuthMode::ImportedToken
    );
    assert_eq!(
        parsed.preview.rows[0].warnings,
        vec![ImportWarning::new(ImportWarningCode::AccessTokenOnly)]
    );
    assert_eq!(
        parsed.items[0].account_id.as_deref(),
        Some("selected-workspace")
    );
    assert_eq!(parsed.items[0].secrets().refresh_token(), None);
}

#[test]
fn cockpit_login_notes_are_preserved_but_never_returned_in_preview() {
    let email = "cockpit-private@example.test";
    let password = "synthetic-cockpit-password";
    let totp = "GEZDGNBVGY3TQOJQ";
    let name = "C".repeat(96);
    let export = json!([{
        "type": "codex", "access_token": ACCESS, "refresh_token": REFRESH,
        "account_id": "acct_cockpit", "account_name": name, "email": email,
        "account_password": password, "two_factor_secret": totp, "tags": ["work"]
    }]);
    let parsed = parse_import(&export.to_string(), None, &[]).unwrap();
    let account = &parsed.items[0];
    assert_eq!(account.label, name);
    assert_eq!(account.email(), Some(email));
    assert_eq!(account.password(), Some(password));
    assert_eq!(account.totp_secret(), Some(totp));
    assert_eq!(account.tags, BTreeSet::from(["work".to_string()]));
    let preview = serde_json::to_string(&parsed.preview).unwrap();
    for secret in [email, password, totp, ACCESS, REFRESH] {
        assert!(!preview.contains(secret));
    }
}

#[test]
fn codex_manager_record_id_is_not_a_provider_workspace_id() {
    let mut export = json!({
        "tokens": {"access_token": ACCESS, "refresh_token": REFRESH, "id_token": ID, "account_id": "local-record"},
        "meta": {"issuer": "https://auth.openai.com", "label": "Manager", "chatgptAccountId": "provider-workspace"},
    });
    let parsed = parse_import(&export.to_string(), None, &[]).unwrap();
    assert_eq!(
        parsed.items[0].account_id.as_deref(),
        Some("provider-workspace")
    );
    export["meta"]["chatgptAccountId"] = Value::Null;
    let parsed = parse_import(&export.to_string(), None, &[]).unwrap();
    assert!(parsed.items[0].account_id.is_none());
}
