use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

const EXPORTED_AT_MS: u64 = 1_788_000_000_000;
const ISSUED_AT_SECONDS: u64 = 1_787_999_800;

fn export_cpa(account: &AccountExportCredential) -> AccountExportDocument {
    build_account_export(
        AccountExportFormat::Cpa,
        std::slice::from_ref(account),
        EXPORTED_AT_MS,
        None,
    )
    .unwrap()
}

fn token(claims: Value) -> String {
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("header.{payload}.signature")
}

#[test]
fn cpa_export_requires_one_account_per_file() {
    let result = build_account_export(
        AccountExportFormat::Cpa,
        &[fixture(), fixture()],
        EXPORTED_AT_MS,
        None,
    );
    assert!(matches!(
        result,
        Err(crate::Error::Validation(message)) if message == "CLIProxyAPI requires one account per file"
    ));
}

#[test]
fn cpa_proxy_round_trip_keeps_secrets_out_of_preview() {
    let proxy = "https://fixture-login:fixture-password@proxy.example.test:8443/";
    let account = AccountExportCredential {
        transfer_proxy_url: Some(proxy.into()),
        transfer_proxy_hint: Some(crate::accounts::AccountProxyHint::CheckedProxy {
            country_code: "DE".into(),
        }),
        ..fixture()
    };
    let document = export_cpa(&account);
    let value: Value = serde_json::from_str(&document.content).unwrap();
    assert_eq!(value["type"], "codex");
    assert_eq!(value["proxy_url"], proxy);
    assert!(value.get("proxyHint").is_none());
    let parsed = crate::accounts::parse_import(&document.content, None, &[]).unwrap();
    assert_eq!(parsed.items[0].bundle_proxy_url(), Some(proxy));
    assert_eq!(
        parsed.preview.rows[0].bundle_proxy_endpoint.as_deref(),
        Some("https://proxy.example.test:8443")
    );
    let preview = serde_json::to_string(&parsed.preview).unwrap();
    let debug = format!("{document:?} {parsed:?} {:?}", parsed.items);
    for secret in ["fixture-login", "fixture-password"] {
        assert!(!preview.contains(secret));
        assert!(!debug.contains(secret));
    }
}

#[test]
fn cpa_last_refresh_tracks_the_current_access_token_not_export_or_import_time() {
    let account = AccountExportCredential {
        access_token: token(json!({"iat": ISSUED_AT_SECONDS})),
        id_token: Some(token(json!({"iat": ISSUED_AT_SECONDS - 600}))),
        expires_at_ms: Some(EXPORTED_AT_MS - 100_000),
        issued_at_ms: EXPORTED_AT_MS,
        ..fixture()
    };
    let value: Value = serde_json::from_str(&export_cpa(&account).content).unwrap();
    assert_eq!(
        value["last_refresh"],
        crate::accounts::export::build::timestamp(ISSUED_AT_SECONDS * 1_000).unwrap()
    );
    assert_eq!(
        value["expired"],
        crate::accounts::export::build::timestamp(EXPORTED_AT_MS - 100_000).unwrap()
    );
}

#[test]
fn cpa_omits_last_refresh_without_a_plausible_access_token_issue_time() {
    let mut account = AccountExportCredential {
        id_token: Some(token(json!({"iat": ISSUED_AT_SECONDS}))),
        expires_at_ms: Some(EXPORTED_AT_MS - 100_000),
        ..fixture()
    };
    for access_token in [
        ACCESS.into(),
        token(json!({"iat": 0})),
        token(json!({"iat": u64::MAX})),
        token(json!({"iat": EXPORTED_AT_MS / 1_000 + 1})),
        token(json!({"iat": EXPORTED_AT_MS / 1_000 - 100})),
    ] {
        account.access_token = access_token;
        let value: Value = serde_json::from_str(&export_cpa(&account).content).unwrap();
        assert!(value.get("last_refresh").is_none());
    }
}
