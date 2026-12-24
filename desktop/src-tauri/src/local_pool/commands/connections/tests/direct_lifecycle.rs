//! Exercise the Desktop boundary after issuance. Manual inventories avoid any
//! provider I/O; TLS exchange and generation are covered in the shared core.
use super::super::*;
use crate::local_pool::{
    source_connection::{SourceKeyChange, grant::Credential, save_source_key},
    store::secret_store,
};
use serde_json::json;
use zenith_relay_core::providers::keys::{KEY_ENDPOINTS, KeyAccess, KeyConnector};

fn inventory() -> Vec<ProviderSourceRecord> {
    let mut rows = Vec::new();
    let mut add = |base: &str, wire, access| {
        let mut row = ProviderSourceRecord::new(
            format!("source_{}", Uuid::new_v4().simple()),
            "Fixture".into(),
            base.into(),
            wire,
        );
        row.key_access = access;
        row.models = vec!["gemini-fixture".into(), "other".into()];
        row.excluded_models = vec!["other".into()];
        row.priority = 7;
        row.purchase_cost_micro_usd = row.personal_subscription().then_some(12_000_000);
        rows.push(row);
    };
    add(
        "https://compatible.example.test/v1",
        WireApi::Responses,
        None,
    );
    let mut seen = Vec::new();
    for entry in KEY_ENDPOINTS {
        if seen.contains(&entry.connector) {
            continue;
        }
        seen.push(entry.connector);
        let access = KeyAccess {
            connector: entry.connector,
            grant_expires_at_ms: None,
            extra_usage_disabled: entry.subscription,
            reserve_basis_points: 0,
        };
        add(entry.base_url, entry.upstream[0], Some(access));
        if entry.connector == KeyConnector::Huggingface {
            add(
                entry.base_url,
                entry.upstream[0],
                Some(KeyAccess {
                    grant_expires_at_ms: Some(zenith_relay_core::unix_time_ms() + 600_000),
                    ..access
                }),
            );
        }
    }
    add(
        "https://aiplatform.googleapis.com/v1/projects/project-test/locations/global/publishers/google",
        WireApi::Gemini,
        Some(KeyAccess {
            connector: KeyConnector::Vertex,
            grant_expires_at_ms: Some(zenith_relay_core::unix_time_ms() + 600_000),
            extra_usage_disabled: false,
            reserve_basis_points: 0,
        }),
    );
    rows
}

fn token(row: &ProviderSourceRecord, version: u8) -> String {
    let prefix = match row.key_access.map(|a| a.connector) {
        Some(KeyConnector::MinimaxPlan) => "sk-cp-",
        Some(KeyConnector::KimiCode) => "sk-kimi-",
        Some(KeyConnector::Openrouter) => "sk-or-",
        Some(KeyConnector::Huggingface) if row.expiring_grant() => "hf_oauth_",
        _ => "sk-",
    };
    format!("{prefix}private-fixture-{version}-{}", row.id)
}

async fn save_grant(state: &DesktopState, row: &ProviderSourceRecord, version: u8) {
    let access = row.key_access.unwrap();
    let token = token(row, version);
    let secret = match access.connector {
        KeyConnector::Huggingface => Credential::encode(row, "fixture", "owner", &token).unwrap(),
        KeyConnector::Vertex => zeroize::Zeroizing::new(json!({
            "source":row.id, "expires":access.grant_expires_at_ms, "token":token, "location":"global",
            "account":{
                "type":"service_account","project_id":"project-test","client_id":"123456",
                "client_email":"fixture@project-test.iam.gserviceaccount.com",
                "private_key_id":"abcd","private_key":"-----BEGIN PRIVATE KEY-----\nfixture",
                "token_uri":"https://oauth2.googleapis.com/token"
            }
        }).to_string()),
        _ => panic!("unexpected expiring credential"),
    };
    let change = if version == 1 {
        SourceKeyChange::GrantCreate
    } else {
        SourceKeyChange::GrantRenew
    };
    save_source_key(state, row, &secret, change).await.unwrap();
}

#[tokio::test]
async fn direct_keys_and_grants_keep_their_owner_and_policy_across_restarts() {
    const CHILD: &str = "RELAY_TEST_DIRECT_VAULT_STAGE";
    let Ok(phase) = std::env::var(CHILD) else {
        let dir = tempfile::Builder::new()
            .prefix("relay-test-grants-")
            .tempdir()
            .unwrap();
        for phase in ["create", "off", "replace", "reopen", "removed"] {
            let on = phase != "off";
            crate::tests::run_isolated_test(
                concat!(
                    module_path!(),
                    "::direct_keys_and_grants_keep_their_owner_and_policy_across_restarts"
                ),
                |cmd| {
                    cmd.current_dir(dir.path())
                        .env(CHILD, phase)
                        .env_remove("RELAY_AUTH");
                    if matches!(phase, "off" | "replace") {
                        cmd.env(
                            "RELAY_AUTH",
                            json!({"huggingface":on,"vertex":on,"openrouter":on}).to_string(),
                        );
                    }
                },
            )
            .await;
        }
        return;
    };
    let state = super::reopen_vault();
    let _setup = state.setup_guard().await;
    if phase == "create" {
        for row in inventory() {
            let key = token(&row, 1);
            let mut row = edit::prepare_new(&state, row, &key, None).await.unwrap();
            if row.expiring_grant() {
                save_grant(&state, &row, 1).await;
            } else {
                row = edit::save_new(&state, row, &key).await.unwrap();
            }
            assert!(!state.store().unwrap().source(&row.id).unwrap().in_pool);
            row.in_pool = true;
            state.store().unwrap().upsert_source(row).unwrap();
        }
        return;
    }
    let rows = state.store().unwrap().sources().to_vec();
    if phase == "removed" {
        assert!(rows.is_empty());
        return;
    }
    assert_eq!(rows.len(), inventory().len());
    for mut row in rows {
        assert!(row.in_pool && row.enabled);
        assert_eq!(row.priority, 7);
        assert_eq!(row.excluded_models, ["other"]);
        assert_eq!(
            row.purchase_cost_micro_usd,
            row.personal_subscription().then_some(12_000_000)
        );
        assert!(
            !serde_json::to_string(&row)
                .unwrap()
                .contains("private-fixture")
        );
        let loaded = source_connection::load_for_probe(&state, &row);
        let status = source_connection::grant::authorization(&state.store().unwrap(), &row.id);
        if phase == "off" && row.expiring_grant() {
            assert!(status.is_err());
            assert!(loaded.is_err());
            assert!(secret_store::load(&row.secret_ref).unwrap().is_some());
            continue;
        }
        if let Some(info) = status.unwrap() {
            let info = json!(info);
            assert_eq!(info["renewalState"], "current");
            assert_eq!(
                info["renewable"],
                row.key_access.unwrap().connector == KeyConnector::Vertex
            );
            assert!(!info.to_string().contains("private-fixture"));
        } else {
            assert!(!row.expiring_grant());
        }
        assert!(loaded.unwrap().api_key == token(&row, if phase == "reopen" { 2 } else { 1 }));
        match phase.as_str() {
            "off" => {}
            "replace" => {
                let before = state
                    .store()
                    .unwrap()
                    .source_refresh_fence(&row.id)
                    .unwrap();
                let next = token(&row, 2);
                if row.expiring_grant() {
                    assert!(
                        edit::rotate_source_key(&state, row.clone(), &next)
                            .await
                            .is_err()
                    );
                    row.key_access.as_mut().unwrap().grant_expires_at_ms =
                        Some(zenith_relay_core::unix_time_ms() + 1_200_000);
                    save_grant(&state, &row, 2).await;
                } else {
                    edit::rotate_source_key(&state, row, &next).await.unwrap();
                }
                assert!(
                    state
                        .store()
                        .unwrap()
                        .ensure_source_refresh_current(&before)
                        .is_err()
                );
            }
            "reopen" => {
                source_connection::delete_source(&state, &row.id)
                    .await
                    .unwrap();
                assert!(secret_store::load(&row.secret_ref).unwrap().is_none());
            }
            _ => panic!("unknown fixture stage"),
        }
    }
}
