use super::*;
use serde_json::json;

#[test]
fn cpa_rejects_invalid_or_unsupported_file_proxies_without_disclosing_them() {
    for proxy in [
        json!("direct"),
        json!("socks5://fixture-user:fixture-password@proxy.example.test:1080"),
        json!("https://proxy.example.test"),
        json!({"url": "http://fixture-user:fixture-password@proxy.example.test:8080"}),
    ] {
        let value = json!({"type": "codex", "access_token": ACCESS, "proxy_url": proxy});
        let parsed = parse_import(&value.to_string(), None, &[]).unwrap();
        assert!(parsed.items.is_empty());
        let row = &parsed.preview.rows[0];
        assert!(!row.selectable);
        assert_eq!(
            row.error.as_ref().unwrap().code,
            ImportIssueCode::InvalidProxyUrl
        );
        let preview = serde_json::to_string(&parsed.preview).unwrap();
        assert!(!preview.contains("fixture-password"));
        assert!(!preview.contains("proxy.example.test"));
    }
}

#[test]
fn cpa_inline_proxy_applies_only_to_standalone_codex_token_records() {
    let proxy = "http://proxy.example.test:8123/";
    let codex = json!({
        "type": "codex",
        "access_token": ACCESS,
        "proxy_url": proxy,
        "proxyHint": {"kind": "last_sign_in", "countryCode": "DE"}
    });
    let batch = combine_import_documents(&[
        codex.to_string(),
        json!({"access_token": "synthetic-other-token"}).to_string(),
    ])
    .unwrap();
    let parsed = parse_import(&batch, None, &[]).unwrap();
    assert_eq!(parsed.items.len(), 2);
    assert_eq!(parsed.items[0].bundle_proxy_url(), Some(proxy));
    assert!(parsed.items[0].bundle_proxy_hint.is_none());
    assert!(parsed.items[1].bundle_proxy_url().is_none());

    for value in [
        json!({"accounts": [codex.clone()]}),
        json!({"format": "zenith", "version": 1, "accounts": [codex.clone()]}),
        json!({"type": "other", "access_token": ACCESS, "proxy_url": proxy}),
        json!({"type": "codex", "api_key": API_KEY, "proxy_url": proxy}),
        json!({"type": "codex", "access_token": ACCESS, "proxy_url": proxy, "oauth_client_kind": "excel_bps"}),
    ] {
        let parsed = parse_import(&value.to_string(), None, &[]).unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert!(parsed.items[0].bundle_proxy_url().is_none());
        assert!(parsed.preview.rows[0].bundle_proxy_endpoint.is_none());
    }
}

#[test]
fn cpa_import_explicitly_keeps_codex_or_requests_siwc_sign_in() {
    let proxy = "http://proxy.example.test:8123/";
    let fixture = |selection| {
        json!({
            "type": "codex", "account_id": "fixture-workspace", "access_token": ACCESS,
            "proxy_url": proxy, "use_siwc": selection,
            "siwc": {"access_token": "synthetic-foreign-siwc"}
        })
    };
    let codex = parse_import(&fixture(json!(false)).to_string(), None, &[]).unwrap();
    assert_eq!(codex.items[0].secrets().access_token(), Some(ACCESS));
    assert!(codex.items[0].secrets().siwc_registration().is_none());
    assert_eq!(codex.items[0].bundle_proxy_url(), Some(proxy));

    for value in [
        fixture(json!(true)),
        fixture(json!("false")),
        {
            let mut row = fixture(json!(true));
            row.as_object_mut().unwrap().remove("use_siwc");
            row
        },
        json!({"type": "codex", "access_token": ACCESS, "use_siwc": true}),
    ] {
        let parsed = parse_import(&value.to_string(), None, &[]).unwrap();
        assert!(parsed.items.is_empty());
        assert_eq!(
            parsed.preview.rows[0].error.as_ref().unwrap().code,
            ImportIssueCode::SiwcSignInRequired
        );
    }
}
