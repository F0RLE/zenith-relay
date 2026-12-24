use super::*;
use serde_json::json;

mod cpa;

const ACCESS: &str = "synthetic-export-access-token";
const REFRESH: &str = "synthetic-export-refresh-token";
const ID_TOKEN: &str = "synthetic.export.id-token";

#[test]
fn zenith_counts_cards_without_dropping_their_connections() {
    let mut methods = [fixture(), fixture(), fixture()];
    methods[1].account_id = Some("standalone".into());
    methods[2].oauth_client_kind = crate::providers::chatgpt::OAuthClientKind::ExcelBps;
    let doc = build_account_export_with_routes(
        AccountExportFormat::Zenith,
        &methods,
        1,
        None,
        &[crate::accounts::BundleRouteGroup {
            members: vec![2, 0],
            selected: 0,
        }],
    )
    .unwrap();
    assert_eq!(doc.account_count, 2);
    let data: Value = serde_json::from_str(&doc.content).unwrap();
    assert_eq!(data["accounts"].as_array().unwrap().len(), 3);
    assert_eq!(data["routes"][0], json!({"members": [2, 0], "selected": 0}));
}

#[test]
fn proxy_bundle_uses_file_local_indices_and_redacts_auth_from_preview() {
    let route = "http://fixture-login:fixture-password@proxy.example.test:8123/";
    let mut accounts = [fixture(), fixture(), fixture(), fixture()];
    for (i, account) in accounts.iter_mut().enumerate() {
        account.account_id = Some(format!("fixture-account-{i}"));
        account.transfer_proxy_url = match i {
            0 | 1 => Some(route.into()),
            2 => Some(route.replace("fixture-password", "distinct-password")),
            _ => None,
        };
    }
    let doc = build_account_export(AccountExportFormat::Zenith, &accounts, 1, None).unwrap();
    let json: Value = serde_json::from_str(&doc.content).unwrap();
    assert_eq!(json["version"], 2);
    assert_eq!(json["proxies"].as_array().unwrap().len(), 2);
    assert_eq!(json["accounts"][0]["proxyIndex"], 0);
    assert_eq!(json["accounts"][1]["proxyIndex"], 0);
    assert_eq!(json["accounts"][2]["proxyIndex"], 1);
    assert!(json["accounts"][3].get("proxyIndex").is_none());
    let other = r#"{"access_token":"synthetic-separate-account"}"#;
    let parsed = crate::accounts::parse_import_documents(&[other.into(), doc.content]).unwrap();
    assert_eq!(parsed.items.len(), 5);
    for (item, account) in parsed.items[1..].iter().zip(&accounts) {
        assert_eq!(
            item.bundle_proxy_url(),
            account.transfer_proxy_url.as_deref()
        );
    }
    assert_eq!(
        parsed.preview.rows[1].bundle_proxy_endpoint.as_deref(),
        Some("http://proxy.example.test:8123")
    );
    let visible = format!(
        "{parsed:?} {:?} {}",
        parsed.items,
        serde_json::to_string(&parsed.preview).unwrap()
    );
    for secret in ["fixture-login", "fixture-password", "distinct-password"] {
        assert!(!visible.contains(secret));
    }
    for invalid in [json!(-1), json!(2), json!("0"), Value::Null] {
        let mut bad = json.clone();
        bad["accounts"][0]["proxyIndex"] = invalid;
        assert!(crate::accounts::parse_import(&bad.to_string(), None, &[]).is_err());
    }
    assert!(build_account_export(AccountExportFormat::Sub2api, &accounts, 1, None).is_err());
    let plain = build_account_export(AccountExportFormat::Zenith, &[fixture()], 1, None).unwrap();
    let plain: Value = serde_json::from_str(&plain.content).unwrap();
    assert_eq!(plain["version"], 1);
    assert!(plain.get("proxies").is_none());
}

#[test]
fn proxy_hint_round_trips_only_with_a_bound_proxy() {
    use crate::accounts::{AccountProxyHint, parse_import};

    let mut account = fixture();
    account.transfer_proxy_hint = Some(AccountProxyHint::LastSignIn {
        country_code: Some("de".into()),
    });
    let export = |account: &AccountExportCredential| {
        let document = build_account_export(
            AccountExportFormat::Zenith,
            std::slice::from_ref(account),
            1,
            None,
        )
        .unwrap();
        serde_json::from_str::<Value>(&document.content).unwrap()
    };
    let mut unbound = export(&account);
    assert!(unbound["accounts"][0].get("proxyHint").is_none());
    unbound["accounts"][0]["proxyHint"] = json!({"kind": "checked_proxy", "countryCode": "DE"});
    assert!(
        parse_import(&unbound.to_string(), None, &[]).unwrap().items[0]
            .bundle_proxy_hint
            .is_none()
    );

    account.transfer_proxy_url = Some("http://proxy.example.test:8123/".into());
    let mut bound = export(&account);
    assert_eq!(
        bound["accounts"][0]["proxyHint"],
        json!({"kind": "last_sign_in", "countryCode": "DE"})
    );
    assert_eq!(
        parse_import(&bound.to_string(), None, &[]).unwrap().items[0].bundle_proxy_hint,
        Some(AccountProxyHint::LastSignIn {
            country_code: Some("DE".into()),
        })
    );
    bound["accounts"][0]["proxyHint"] =
        json!({"kind": "checked_proxy", "countryCode": "203.0.113.9"});
    let parsed = parse_import(&bound.to_string(), None, &[]).unwrap();
    assert!(parsed.items[0].bundle_proxy_hint.is_none());
    assert!(parsed.items[0].bundle_proxy_url().is_some());
}

fn siwc_fixture() -> AccountExportCredential {
    let registration = crate::providers::chatgpt::SiwcRegistration {
        client_id: "oaiapp_synthetic_export".into(),
        host_id: "urn:uuid:synthetic-export-host".into(),
        issuer: crate::providers::chatgpt::SIWC_ISSUER.into(),
        subject: "synthetic-export-subject".into(),
        scopes: vec!["resource.invoke".into(), "chatgpt.tokens.use.direct".into()],
        earliest_refresh_at_ms: Some(1_788_000_100_000),
        requires_reauthentication: false,
    };
    AccountExportCredential {
        oauth_client_kind: crate::providers::chatgpt::OAuthClientKind::Siwc,
        account_id: Some(registration.identity_key()),
        user_id: Some(registration.subject.clone()),
        siwc_registration: Some(registration),
        ..fixture()
    }
}

#[test]
fn zenith_round_trip_preserves_all_three_issuing_clients() {
    use crate::providers::chatgpt::OAuthClientKind;
    let excel = AccountExportCredential {
        oauth_client_kind: OAuthClientKind::ExcelBps,
        ..fixture()
    };
    let document = build_account_export(
        AccountExportFormat::Zenith,
        &[fixture(), siwc_fixture(), excel],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let parsed = crate::accounts::parse_import(&document.content, None, &[]).unwrap();
    assert_eq!(parsed.items.len(), 3);
    for (item, kind) in parsed.items.iter().zip([
        OAuthClientKind::Codex,
        OAuthClientKind::Siwc,
        OAuthClientKind::ExcelBps,
    ]) {
        assert_eq!(item.secrets().oauth_client_kind(), Some(kind));
        assert_eq!(item.secrets().access_token(), Some(ACCESS));
        assert_eq!(item.secrets().refresh_token(), Some(REFRESH));
        assert_eq!(item.secrets().id_token(), Some(ID_TOKEN));
        assert_eq!(
            item.secrets().siwc_issued_at_ms(),
            (kind == OAuthClientKind::Siwc).then_some(1_788_000_000_000)
        );
        assert_eq!(item.expires_at_ms, Some(1_788_003_600_000));
    }
    let registration = parsed.items[1].secrets().siwc_registration().unwrap();
    assert_eq!(registration.client_id, "oaiapp_synthetic_export");
    assert_eq!(registration.host_id, "urn:uuid:synthetic-export-host");
    assert_eq!(registration.earliest_refresh_at_ms, Some(1_788_000_100_000));
    assert_eq!(
        parsed.items[1].account_id.as_deref(),
        Some(registration.identity_key().as_str())
    );
    assert!(registration.requires_reauthentication);
    assert!(!registration.plan_use_enabled());
    assert!(!format!("{registration:?}").contains("synthetic"));
    assert!(!format!("{parsed:?}").contains(ACCESS));
}

#[test]
fn siwc_export_rejects_lossy_formats_and_incomplete_registrations() {
    for format in AccountExportFormat::all()
        .into_iter()
        .filter(|format| *format != AccountExportFormat::Zenith)
    {
        assert!(build_account_export(format, &[siwc_fixture()], 1_788_000_000_000, None).is_err());
    }
    let mut incomplete = siwc_fixture();
    incomplete.siwc_registration = None;
    assert!(
        build_account_export(
            AccountExportFormat::Zenith,
            &[incomplete],
            1_788_000_000_000,
            None
        )
        .is_err()
    );
    let mut wrong_client = siwc_fixture();
    wrong_client.oauth_client_kind = crate::providers::chatgpt::OAuthClientKind::Codex;
    assert!(
        build_account_export(
            AccountExportFormat::Zenith,
            &[wrong_client],
            1_788_000_000_000,
            None
        )
        .is_err()
    );
}

#[test]
fn siwc_import_rejects_conflicting_client_and_registration_metadata() {
    let document = build_account_export(
        AccountExportFormat::Zenith,
        &[siwc_fixture()],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let source: Value = serde_json::from_str(&document.content).unwrap();
    for (path, value) in [
        (
            "/accounts/0/client_id",
            json!(crate::providers::chatgpt::CODEX_OAUTH_CLIENT_ID),
        ),
        ("/accounts/0/oauth_client_kind", json!("excel_bps")),
        (
            "/accounts/0/siwc/issuer",
            json!("https://not-openai.example"),
        ),
        (
            "/accounts/0/siwc/clientId",
            json!(crate::providers::chatgpt::SIWC_BOOTSTRAP_CLIENT_ID),
        ),
        ("/accounts/0/siwc/subject", json!("")),
        ("/accounts/0/siwc", Value::Null),
    ] {
        let mut input = source.clone();
        *input.pointer_mut(path).unwrap() = value;
        let parsed = crate::accounts::parse_import(&input.to_string(), None, &[]).unwrap();
        assert!(parsed.items.is_empty(), "{path}");
    }
}

#[test]
fn all_supported_formats_are_valid_json_and_never_include_proxy_fields() {
    for format in AccountExportFormat::all() {
        let document = build_account_export(format, &[fixture()], 1_788_000_000_000, None).unwrap();
        document.validate().unwrap();
        let value: Value = serde_json::from_str(&document.content).unwrap();
        assert!(document.content.contains(ACCESS), "{format:?}");
        assert!(document.content.contains(REFRESH), "{format:?}");
        if format != AccountExportFormat::NineRouter {
            assert!(document.content.contains(ID_TOKEN), "{format:?}");
        }
        assert!(!document.content.contains("proxy.example"), "{format:?}");
        assert!(!document.content.contains("proxy_url"), "{format:?}");
        assert_eq!(
            document.content.contains("\"oauth_client_kind\""),
            format == AccountExportFormat::Zenith
        );
        assert!(value.is_object());
    }
}

#[test]
fn sub2api_matches_the_versioned_popular_export_container() {
    let document = build_account_export(
        AccountExportFormat::Sub2api,
        &[fixture(), fixture()],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let value: Value = serde_json::from_str(&document.content).unwrap();
    assert_eq!(value["type"], "sub2api-data");
    assert_eq!(value["version"], 1);
    assert_eq!(value["proxies"], json!([]));
    assert_eq!(value["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(value["accounts"][0]["credentials"]["plan_type"], "plus");
    assert_eq!(document.file_name, "accounts-sub2api.json");
}

#[test]
fn cockpit_export_carries_safe_name_and_tags() {
    let mut account = fixture();
    account.tags.extend([
        " team ".into(),
        "bad\nvalue".into(),
        format!("token {ACCESS}"),
        "x".repeat(crate::accounts::MAX_ACCOUNT_TAG_CHARS + 1),
    ]);
    let document = build_account_export(
        AccountExportFormat::Cockpit,
        &[account],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let value: Value = serde_json::from_str(&document.content).unwrap();

    assert_eq!(value["account_name"], "Synthetic Plus");
    assert_eq!(value["tags"], json!(["team", "work"]));

    let parsed = crate::accounts::parse_import(&document.content, None, &[]).unwrap();
    assert_eq!(
        parsed.items[0].tags,
        std::collections::BTreeSet::from(["team".to_string(), "work".to_string()])
    );
}

#[test]
fn single_exports_are_objects_and_bulk_exports_are_arrays() {
    for format in AccountExportFormat::all().into_iter().filter(|format| {
        !matches!(
            format,
            AccountExportFormat::Zenith | AccountExportFormat::Sub2api | AccountExportFormat::Cpa
        )
    }) {
        let single = build_account_export(format, &[fixture()], 1_788_000_000_000, None).unwrap();
        let bulk =
            build_account_export(format, &[fixture(), fixture()], 1_788_000_000_000, None).unwrap();
        assert!(
            serde_json::from_str::<Value>(&single.content)
                .unwrap()
                .is_object()
        );
        assert!(
            serde_json::from_str::<Value>(&bulk.content)
                .unwrap()
                .is_array()
        );
    }
}

#[test]
fn zenith_is_a_versioned_described_account_bundle() {
    let document = build_account_export(
        AccountExportFormat::Zenith,
        &[fixture(), fixture()],
        1_788_000_000_000,
        Some("  Seller description\nSecond line  "),
    )
    .unwrap();
    let value: Value = serde_json::from_str(&document.content).unwrap();

    assert_eq!(value["format"], "zenith");
    assert_eq!(value["version"], 1);
    assert_eq!(value["description"], "  Seller description\nSecond line  ");
    assert_eq!(value["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(value["accounts"][0]["provider"], "openai");
    assert_eq!(value["accounts"][0]["auth"]["type"], "oauth");
    assert_eq!(
        value["accounts"][0]["identity"]["accountId"],
        "account-secret-id"
    );
    assert_eq!(value["accounts"][0]["subscription"]["plan"], "plus");
    assert!(value.get("proxies").is_none());
    assert!(value["accounts"][0].get("enabled").is_none());
    assert!(value["accounts"][0].get("allowedModels").is_none());
    assert_eq!(document.file_name, "zenith.json");
}

#[test]
fn access_token_only_accounts_export_in_every_supported_format() {
    let mut account = fixture();
    account.refresh_token = None;
    account.id_token = None;
    account.account_id = None;
    account.user_id = None;
    account.organization_id = None;
    for format in AccountExportFormat::all() {
        let document = build_account_export(
            format,
            std::slice::from_ref(&account),
            1_788_000_000_000,
            None,
        )
        .unwrap();
        document.validate().unwrap();
        assert!(document.content.contains(ACCESS), "{format:?}");
    }
}

#[test]
fn axon_hub_omits_a_missing_refresh_token() {
    let mut account = fixture();
    account.refresh_token = None;
    let document = build_account_export(
        AccountExportFormat::AxonHub,
        &[account],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let value: Value = serde_json::from_str(&document.content).unwrap();

    assert!(value["tokens"].get("refresh_token").is_none());
    assert!(!document.content.contains("__missing_refresh_token__"));
    assert!(value.get("axonhub_note").is_none());
}

#[test]
fn codex_export_preserves_the_required_null_api_key_field() {
    let document = build_account_export(
        AccountExportFormat::Codex,
        &[fixture()],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let value: Value = serde_json::from_str(&document.content).unwrap();
    assert!(value.get("OPENAI_API_KEY").is_some_and(Value::is_null));
}

#[test]
fn debug_and_validation_do_not_expose_exported_secrets() {
    let credential = fixture();
    let document = build_account_export(
        AccountExportFormat::Codex,
        std::slice::from_ref(&credential),
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let debug = format!("{credential:?} {document:?}");
    for secret in [
        ACCESS,
        REFRESH,
        ID_TOKEN,
        "person@example.test",
        "account-secret-id",
    ] {
        assert!(!debug.contains(secret));
    }

    let invalid = AccountExportDocument {
        format: AccountExportFormat::Codex,
        account_count: 1,
        file_name: "../auth.json".into(),
        content: document.content,
    };
    assert!(invalid.validate().is_err());
}

#[test]
fn request_rejects_duplicates_and_unsafe_account_ids() {
    let valid = AccountExportRequest {
        account_ids: vec!["account_safe".into()],
        format: AccountExportFormat::Sub2api,
        description: None,
    };
    assert!(valid.validate().is_ok());
    assert!(
        AccountExportRequest {
            account_ids: vec!["account_safe".into()],
            format: AccountExportFormat::Zenith,
            description: Some("Seller description".into()),
        }
        .validate()
        .is_ok()
    );
    assert!(
        AccountExportRequest {
            account_ids: vec!["account_safe".into()],
            format: AccountExportFormat::Sub2api,
            description: Some("Not supported here".into()),
        }
        .validate()
        .is_err()
    );
    for account_ids in [
        Vec::new(),
        vec!["account_safe".into(), "account_safe".into()],
        vec!["../account".into()],
    ] {
        assert!(
            AccountExportRequest {
                account_ids,
                format: AccountExportFormat::Sub2api,
                description: None,
            }
            .validate()
            .is_err()
        );
    }
}

fn fixture() -> AccountExportCredential {
    AccountExportCredential {
        transfer_proxy_url: None,
        transfer_proxy_hint: None,
        oauth_client_kind: Default::default(),
        siwc_registration: None,
        basis_points_headers: None,
        label: "Synthetic Plus".into(),
        email: Some("person@example.test".into()),
        phone: None,
        password: None,
        totp_secret: None,
        access_token: ACCESS.into(),
        refresh_token: Some(REFRESH.into()),
        id_token: Some(ID_TOKEN.into()),
        account_id: Some("account-secret-id".into()),
        user_id: Some("user-secret-id".into()),
        organization_id: Some("organization-secret-id".into()),
        plan_type: Some("plus".into()),
        expires_at_ms: Some(1_788_003_600_000),
        issued_at_ms: 1_788_000_000_000,
        subscription_active_until_ms: Some(1_900_000_000_000),
        created_at_ms: 1_787_000_000_000,
        priority: 10,
        enabled: true,
        tags: BTreeSet::from(["work".into(), "team".into()]),
    }
}

#[test]
fn export_carries_login_notes_only_when_present() {
    let mut account = fixture();
    account.phone = Some("950000000".into());
    account.password = Some("synthetic-password".into());
    account.totp_secret = Some("GEZDGNBVGY3TQOJQ".into());
    let mut without_notes = fixture();
    without_notes.email = None;
    for format in AccountExportFormat::all() {
        let round_trip = |account: &AccountExportCredential| {
            let document = build_account_export(
                format,
                std::slice::from_ref(account),
                1_788_000_000_000,
                None,
            )
            .unwrap();
            let mut parsed = crate::accounts::parse_import(&document.content, None, &[]).unwrap();
            assert_eq!(parsed.items.len(), 1, "{format:?}");
            parsed.items.pop().unwrap()
        };
        let item = round_trip(&account);
        assert_eq!(item.email(), account.email.as_deref(), "{format:?}");
        assert_eq!(item.phone(), account.phone.as_deref(), "{format:?}");
        assert_eq!(item.password(), account.password.as_deref(), "{format:?}");
        assert_eq!(
            item.totp_secret(),
            account.totp_secret.as_deref(),
            "{format:?}"
        );

        let plain = round_trip(&without_notes);
        assert_eq!(plain.email(), None, "{format:?}");
        assert_eq!(plain.phone(), None, "{format:?}");
        assert_eq!(plain.password(), None, "{format:?}");
        assert_eq!(plain.totp_secret(), None, "{format:?}");
    }
    let debug = format!("{account:?}");
    assert!(!debug.contains("synthetic-password"));
    assert!(!debug.contains("GEZDGNBVGY3TQOJQ"));
}

#[test]
fn cockpit_exports_login_notes_under_the_receivers_field_names() {
    let mut account = fixture();
    account.phone = Some("950000000".into());
    account.password = Some("synthetic-password".into());
    account.totp_secret = Some("GEZDGNBVGY3TQOJQ".into());
    let document = build_account_export(
        AccountExportFormat::Cockpit,
        &[account],
        1_788_000_000_000,
        None,
    )
    .unwrap();
    let payload: Value = serde_json::from_str(&document.content).unwrap();
    assert_eq!(payload["phone_number"], "950000000");
    assert_eq!(payload["account_password"], "synthetic-password");
    assert_eq!(payload["two_factor_secret"], "GEZDGNBVGY3TQOJQ");
    for key in ["phone", "password", "2fa"] {
        assert!(payload.get(key).is_none());
    }
}
