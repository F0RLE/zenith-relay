use super::*;
use zenith_relay_core::accounts::{AccountAuthMode, parse_import};

const WORKSPACE: &str = "synthetic-workspace";

pub(super) fn stored(id: &str, kind: OAuthClientKind, access: &str) -> StoredCodexCredentials {
    StoredCodexCredentials::new(
        id,
        access.into(),
        None,
        None,
        None,
        1,
        1,
        None,
        Some(WORKSPACE.into()),
        None,
        None,
        None,
        false,
    )
    .unwrap()
    .with_oauth_client_kind(kind)
}

pub(super) fn record(stored: &StoredCodexCredentials) -> LocalAccountRecord {
    records::new_account_record(stored, AccountAuthMode::OAuth, Vec::new(), 0, 1).unwrap()
}

#[test]
fn preview_inventory_uses_one_load_per_account_for_both_lookups() {
    let saved = [
        stored("account_native", OAuthClientKind::Codex, "synthetic-native"),
        stored(
            "account_excel",
            OAuthClientKind::ExcelBps,
            "synthetic-excel",
        ),
    ];
    let accounts = saved
        .iter()
        .map(|stored| {
            let mut account = record(stored);
            account.account.identity.identity_hash = "legacy-identity".into();
            account
        })
        .collect();
    let parsed = parse_import(
        r#"[
            {"account_id":"synthetic-workspace","access_token":"synthetic-native"},
            {"account_id":"synthetic-workspace","oauth_client_kind":"excel_bps",
             "access_token":"synthetic-wrong-grant"}
        ]"#,
        None,
        &[],
    )
    .unwrap();
    let mut reads = Vec::new();
    let inventory = ImportAccountInventory::read(
        accounts,
        GatewaySettings::default(),
        true,
        parsed.items.iter(),
        |id| {
            reads.push(id.to_owned());
            Ok(saved
                .iter()
                .find(|stored| stored.local_account_id() == id)
                .cloned())
        },
    )
    .unwrap();
    assert_eq!(reads, ["account_native", "account_excel"]);
    for (stored, item) in saved.iter().zip(&parsed.items) {
        let identity =
            records::credential_identity_hash(stored.oauth_client_kind(), WORKSPACE, None, None);
        assert_eq!(
            inventory
                .find_account(&identity)
                .unwrap()
                .unwrap()
                .account
                .id,
            stored.local_account_id()
        );
        assert!(inventory.import_keys.contains(&item.identity_key));
    }
    assert_eq!(
        inventory
            .bundle_note_target(&parsed.items[0].item_id)
            .unwrap()
            .unwrap()
            .1,
        "account_native"
    );
    assert!(
        inventory
            .bundle_note_target(&parsed.items[1].item_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_direct_identity_match_does_not_hide_ambiguous_bundle_grants() {
    let first = stored("account_first", OAuthClientKind::Codex, "synthetic-shared");
    let second = stored("account_second", OAuthClientKind::Codex, "synthetic-shared");
    let mut legacy = record(&second);
    legacy.account.identity.identity_hash = "legacy-identity".into();
    let parsed = parse_import(
        r#"{"account_id":"synthetic-workspace","access_token":"synthetic-shared"}"#,
        None,
        &[],
    )
    .unwrap();
    let inventory = ImportAccountInventory::read(
        vec![record(&first), legacy],
        GatewaySettings::default(),
        true,
        parsed.items.iter(),
        |id| {
            Ok([&first, &second]
                .into_iter()
                .find(|stored| stored.local_account_id() == id)
                .cloned())
        },
    )
    .unwrap();
    let identity = records::credential_identity_hash(OAuthClientKind::Codex, WORKSPACE, None, None);
    assert_eq!(
        inventory
            .find_account(&identity)
            .unwrap()
            .unwrap()
            .account
            .id,
        "account_first"
    );
    assert_eq!(
        inventory
            .bundle_note_target(&parsed.items[0].item_id)
            .unwrap_err()
            .code,
        error_codes::RECOVERY_REQUIRED
    );
}

#[test]
fn no_account_work_does_not_read_credentials() {
    let saved = stored(
        "account_unrelated",
        OAuthClientKind::Codex,
        "synthetic-saved",
    );
    let inventory = ImportAccountInventory::read(
        vec![record(&saved)],
        GatewaySettings::default(),
        false,
        std::iter::empty(),
        |_| panic!("unrelated credentials must not be read"),
    )
    .unwrap();
    assert!(inventory.import_keys.is_empty());
    assert!(inventory.bundle_grants.is_empty());
}
