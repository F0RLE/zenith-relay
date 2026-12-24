//! Reopen the same disposable SQLite inventory and encrypted vault under
//! different installation policies. The test binary has an in-memory keyring.
use super::*;
use crate::local_pool::store::secret_store;
use serde_json::json;
use sha2::{Digest, Sha256};
use zenith_relay_core::providers::connectors::AccountConnector;

mod muse;

const CHILD: &str = "RELAY_TEST_PARTNER_VAULT_STAGE";

fn built_in_setup(cmd: &mut std::process::Command, client: Option<&str>) {
    cmd.env_remove("RELAY_AUTH")
        .env_remove("RELAY_PARTNER_OAUTH")
        .env_remove("RELAY_GOOGLE_ULTRA_CLIENT_SECRET")
        .env_remove("RELAY_GOOGLE_ULTRA_CLIENT_VERSION")
        .env_remove("RELAY_ANTIGRAVITY_CLIENT_SECRET")
        .env_remove("RELAY_KIMI_OAUTH_CLIENT_ID")
        .env_remove("RELAY_GITHUB_OAUTH_CLIENT_ID");
    for provider in Provider::ALL {
        let name = json!(provider).as_str().unwrap().to_ascii_uppercase();
        let var = format!("RELAY_{name}_OAUTH_CLIENT_ID");
        cmd.env_remove(&var);
        if let Some(client) = client
            && provider != Provider::Devin
        {
            cmd.env(var, client);
        }
    }
}

#[tokio::test]
async fn setup_catalog_works_without_registration_and_never_exposes_the_client() {
    const STAGE: &str = "RELAY_TEST_AUTH_SETUP";
    let Ok(stage) = std::env::var(STAGE) else {
        for phase in [
            "empty",
            "clients",
            "shared",
            "disabled",
            "custom_client",
            "complete",
        ] {
            crate::tests::run_isolated_test(
                concat!(
                    module_path!(),
                    "::setup_catalog_works_without_registration_and_never_exposes_the_client"
                ),
                |cmd| {
                    cmd.env(STAGE, phase);
                    built_in_setup(cmd, (phase == "clients").then_some("fixture-private"));
                    if matches!(phase, "clients" | "complete") {
                        cmd.env("RELAY_GOOGLE_ULTRA_CLIENT_SECRET", "fixture-private")
                            .env("RELAY_ANTIGRAVITY_CLIENT_SECRET", "fixture-private")
                            .env("RELAY_GOOGLE_ULTRA_CLIENT_VERSION", "fixture-version");
                    }
                    if phase == "custom_client" {
                        cmd.env("RELAY_GOOGLE_ULTRA_OAUTH_CLIENT_ID", "fixture-private");
                    }
                    if matches!(phase, "shared" | "disabled") {
                        cmd.env("RELAY_KIMI_OAUTH_CLIENT_ID", "fixture-private-shared")
                            .env("RELAY_KIMI_AI_OAUTH_CLIENT_ID", "fixture-private-region")
                            .env("RELAY_GITHUB_OAUTH_CLIENT_ID", "fixture-private-personal");
                    }
                    if phase == "disabled" {
                        cmd.env("RELAY_AUTH", r#"{"kimi_ai":false,"github":false,"openrouter":false,"huggingface":false}"#);
                    }
                },
            )
            .await;
        }
        return;
    };
    let disabled = stage == "disabled";
    assert_eq!(require_sign_in(KeyConnector::Openrouter).is_err(), disabled);
    assert_eq!(
        require_sign_in(KeyConnector::Huggingface).is_err(),
        disabled
    );
    assert!(require_sign_in(KeyConnector::Vertex).is_ok());
    let methods = json!(local_authorization_methods());
    assert_eq!(methods, json!(desktop_authorizations()));
    assert!(!methods.to_string().contains("fixture-private"));
    let methods = methods.as_array().unwrap();
    assert_eq!(methods.len(), 16);
    let status = |id: &str| {
        methods.iter().find(|m| m["method"]["id"] == id).unwrap()["readiness"]
            .as_str()
            .unwrap()
    };
    let github = github::local_personal_connectors();
    assert_eq!(github.is_empty(), status("github.device") != "ready");
    assert!(!json!(github).to_string().contains("fixture-private"));
    assert_eq!(
        status("openrouter.headless_pkce"),
        if disabled { "disabled" } else { "ready" }
    );
    let entries = json!(local_partner_connectors().unwrap());
    assert!(!entries.to_string().contains("fixture-private"));
    if stage == "shared" || disabled {
        assert_eq!(github.len(), usize::from(!disabled));
        assert_eq!(status("moonshot.kimi_com_device"), "ready");
        assert_eq!(Application::desktop(Provider::KimiAi).is_err(), disabled);
        for (provider, client) in [
            (Provider::KimiCom, "fixture-private-shared"),
            (Provider::KimiAi, "fixture-private-region"),
        ] {
            if disabled && provider == Provider::KimiAi {
                continue;
            }
            let expected: Application = serde_json::from_value(json!({
                "provider":provider,"access":"desktop","client_id":client
            }))
            .unwrap();
            assert!(Application::desktop(provider).unwrap() == expected);
        }
        return;
    }
    let entries = entries.as_array().unwrap();
    if stage != "custom_client" {
        assert_eq!(entries.len(), Provider::ALL.len());
    }
    for p in Provider::ALL {
        if stage == "custom_client" && p == Provider::GoogleUltra {
            assert_eq!(status(p.connector_id()), "issuer_settings_required");
            assert!(Application::desktop_login(p, true).is_err());
            assert!(!entries.iter().any(|entry| entry["provider"] == json!(p)));
        } else {
            assert_eq!(status(p.connector_id()), "ready");
            assert!(entries.iter().any(|entry| entry["provider"] == json!(p)));
            assert!(Application::desktop(p).unwrap().access == Access::Desktop);
            let confirmed = Application::desktop_login(p, true).unwrap();
            assert!(confirmed.access == Access::Desktop);
            assert!(Application::desktop_for_grant(p).unwrap() == confirmed);
        }
    }
}

fn identified(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::Claude
            | Provider::Antigravity
            | Provider::GoogleUltra
            | Provider::Copilot
            | Provider::Devin
    )
}

fn registration(provider: Provider) -> serde_json::Value {
    json!({
        "provider":provider,
        "client_id":if provider == Provider::Devin { "" } else { "fixture" },
        "redirect_uri":provider.browser().then_some("http://127.0.0.1:53218/callback"),
        "extra_usage_disabled":true
    })
}

// The core and vault-worker tests cover issuance over loopback TLS. Here we
// start at the protected payload, without giving the renderer an import path.
fn grant(
    source: &ProviderSourceRecord,
    provider: Provider,
    owner: u8,
    generation: u8,
) -> partner::StoredGrant {
    sealed_grant(source, provider, owner, generation, identified(provider))
}

fn sealed_grant(
    source: &ProviderSourceRecord,
    provider: Provider,
    owner: u8,
    generation: u8,
    verified: bool,
) -> partner::StoredGrant {
    let expires = source.key_access.unwrap().grant_expires_at_ms.unwrap();
    let registration = registration(provider);
    let client = registration["client_id"].as_str().unwrap();
    let project = if provider == Provider::Antigravity {
        "test-project:"
    } else {
        ""
    };
    let capacity = if verified {
        Sha256::digest(format!("{}:{owner}", provider.connector_id())).into()
    } else {
        *provider.issuer_capacity().as_bytes()
    };
    let parent = match provider {
        Provider::Copilot => Some("gho_private-fixture"),
        Provider::MuseCode => Some("dca:private-fixture"),
        _ => None,
    };
    let mut raw = json!({
        "source":source.id, "provider":provider, "audience":"desktop",
        "application":Sha256::digest(client.as_bytes()).to_vec(),
        "capacity":capacity, "identified":verified, "expires":expires,
        "credential":format!("relay-grant-v1:{}:{project}private-fixture-{generation}",provider.connector_id()),
        "parent":parent.map(|token| json!({"token":token})),
        "refresh":(provider.renewable() && parent.is_none()).then_some("private-refresh")
    });
    if provider == Provider::GoogleUltra {
        // Both access tokens belong to the same login. Other fixtures
        // exercise legacy slots with no authorization generation.
        raw["authorization_revision"] = json!(vec![1_u8; 16]);
    }
    if provider == Provider::MuseCode {
        if expires == partner::PENDING_MUSE_KEY {
            raw["credential"] = json!("");
        } else {
            raw["profile"] = json!({"subscription_active":true,"observed_at_ms":1});
        }
    }
    partner::StoredGrant::read(provider, &source.id, expires, &raw.to_string()).unwrap()
}

async fn enroll(state: &DesktopState, provider: Provider) {
    let app = Application::desktop(provider).unwrap();
    let id = format!("source_{}", Uuid::new_v4().simple());
    let mut source =
        new_source(&app, id, None, zenith_relay_core::unix_time_ms() + 600_000).unwrap();
    source.models = vec!["model-a".into(), "model-b".into()];
    let first = grant(&source, provider, 1, 1);
    let token = first.token(&source.id, &app).unwrap();
    let mut source = edit::prepare_new(state, source, token, None).await.unwrap();
    save_source_key(
        state,
        &source,
        &first.encode().unwrap(),
        SourceKeyChange::GrantCreate,
    )
    .await
    .unwrap();
    assert!(!state.store().unwrap().source(&source.id).unwrap().in_pool);
    let mut other = source.clone();
    other.id = format!("source_{}", Uuid::new_v4().simple());
    other.secret_ref = format!("source:{}", other.id);
    let duplicate = grant(&other, provider, 1, 2).encode().unwrap();
    let saved = save_source_key(state, &other, &duplicate, SourceKeyChange::GrantCreate).await;
    if identified(provider) {
        assert_eq!(
            LocalPoolError::from(saved.unwrap_err()).code,
            ErrorCode::Conflict
        );
    } else {
        saved.unwrap();
        assert_eq!(
            membership(state, &[&source, &other], true).await,
            Some(ErrorCode::Conflict)
        );
        assert_eq!(membership(state, &[&other], true).await, None);
        assert_eq!(
            membership(state, &[&source], true).await,
            Some(ErrorCode::Conflict)
        );
        source_connection::delete_source(state, &other.id)
            .await
            .unwrap();
    }
    assert!(secret_store::load(&other.secret_ref).unwrap().is_none());

    source.in_pool = true;
    source.priority = 7;
    source.purchase_cost_micro_usd = Some(12_000_000);
    source.excluded_models = vec!["model-b".into()];
    let mut store = state.store().unwrap();
    store.upsert_source(source.clone()).unwrap();
    let fence = store.source_refresh_fence(&source.id).unwrap();
    let quota = serde_json::from_value(json!({
        "observedAtMs":100,"windows":[
            {"model":"model-a","unit":"credits","limit":20,"remaining":0,"resetAtMs":900},
            {"model":"model-b","unit":"credits","limit":20,"remaining":10,"resetAtMs":900}
        ]
    }))
    .unwrap();
    store.save_plan_blocks(&fence, &quota).unwrap();
}

fn claim(state: &DesktopState, row: &ProviderSourceRecord, provider: Provider) -> String {
    let raw = secret_store::load(&row.secret_ref).unwrap().unwrap();
    let expires = row.key_access.unwrap().grant_expires_at_ms.unwrap();
    let mut prior = partner::StoredGrant::read(provider, &row.id, expires, &raw).unwrap();
    let marked = prior
        .begin_renewal(&Application::desktop(provider).unwrap())
        .unwrap();
    let write = state.store().unwrap().last_source_write();
    secret_store::mark_refresh(write, &row.secret_ref, &raw, &marked).unwrap();
    assert!(source_connection::stored_key(row).unwrap().is_none());
    marked.to_string()
}

async fn fail_checkpoint(state: &DesktopState, row: &ProviderSourceRecord) {
    // Emulate a provider accepting a rotating token, followed by SQLite
    // rejecting the new credential revision after the vault staged it.
    let provider = Provider::Claude;
    let marked = claim(state, row, provider);
    let mut next = row.clone();
    next.key_access.as_mut().unwrap().grant_expires_at_ms =
        Some(row.key_access.unwrap().grant_expires_at_ms.unwrap() + 30_000);
    let sealed = grant(&next, provider, 1, 2).encode().unwrap();
    let db = rusqlite::Connection::open(state.root.join("data/database/relay.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_checkpoint BEFORE UPDATE ON app_state WHEN NEW.key='sources'
         BEGIN SELECT RAISE(ABORT, 'synthetic checkpoint failure'); END;",
    )
    .unwrap();
    let error = save_source_key(state, &next, &sealed, SourceKeyChange::PartnerRefresh)
        .await
        .unwrap_err();
    assert_eq!(LocalPoolError::from(error).code, ErrorCode::Io);
    db.execute_batch("DROP TRIGGER fail_checkpoint").unwrap();
    assert!(secret_store::load(&row.secret_ref).unwrap().as_deref() == Some(marked.as_str()));
    assert!(source_connection::stored_key(row).unwrap().is_none());
}

async fn recover_checkpoint(state: &DesktopState, row: &ProviderSourceRecord) {
    let provider = Provider::Claude;
    assert!(source_connection::stored_key(row).unwrap().is_none());
    let info = source_connection::grant::authorization(&state.store().unwrap(), &row.id).unwrap();
    assert_eq!(json!(info)["requiresSignIn"], true);
    assert_eq!(json!(info)["renewalState"], "unconfirmed");
    let marked = secret_store::load(&row.secret_ref).unwrap().unwrap();
    let expires = row.key_access.unwrap().grant_expires_at_ms.unwrap();
    let mut fenced = partner::StoredGrant::read(provider, &row.id, expires, &marked).unwrap();
    assert!(
        fenced
            .begin_renewal(&Application::desktop(provider).unwrap())
            .is_err()
    );
    // A new verified login, unlike a replay, can recover this slot.
    let sealed = grant(row, provider, 1, 3).encode().unwrap();
    save_source_key(state, row, &sealed, SourceKeyChange::GrantRenew)
        .await
        .unwrap();
    let key = source_connection::stored_key(row).unwrap().unwrap();
    assert!(key.ends_with("private-fixture-3"));
}

fn check_inventory(state: &DesktopState, enabled: bool) -> Vec<ProviderSourceRecord> {
    let rows = state.store().unwrap().sources().to_vec();
    assert_eq!(rows.len(), Provider::ALL.len());
    for row in &rows {
        assert!(row.in_pool && row.enabled);
        assert_eq!(row.priority, 7);
        assert_eq!(row.purchase_cost_micro_usd, Some(12_000_000));
        assert_eq!(row.excluded_models, ["model-b"]);
        assert!(!serde_json::to_string(row).unwrap().contains("private-"));
        assert!(secret_store::load(&row.secret_ref).unwrap().is_some());
        assert_eq!(
            source_connection::load_for_probe(state, row).is_ok(),
            enabled
        );
        let store = state.store().unwrap();
        let status = source_connection::grant::authorization(&store, &row.id);
        if enabled {
            let info = json!(status.unwrap().unwrap());
            assert_eq!(info["requiresSignIn"], false);
            assert_eq!(info["renewalState"], "current");
            assert!(!info.to_string().contains("private-"));
            let mut changed = row.clone();
            changed.key_access.as_mut().unwrap().extra_usage_disabled = false;
            assert!(source_connection::grant_enabled(&changed));
            changed.key_access = row.key_access;
            changed.base_url = "https://example.invalid".into();
            assert!(!source_connection::grant_enabled(&changed));
        } else {
            assert!(status.is_err());
        }
        let fence = store.source_refresh_fence(&row.id).unwrap();
        let quota = store
            .saved_plan_blocks(&fence, 120)
            .expect("same plan must stay blocked");
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].retained_at_ms, Some(100));
        assert_eq!(quota.windows[0].model.as_deref(), Some("model-a"));
        assert!(store.saved_plan_blocks(&fence, 900).is_none());
    }
    rows
}

async fn replace(state: &DesktopState, row: &ProviderSourceRecord, provider: Provider) {
    let access = row.key_access.unwrap();
    let mut next = row.clone();
    next.key_access.as_mut().unwrap().grant_expires_at_ms =
        Some(access.grant_expires_at_ms.unwrap() + 600_000);
    let before = state
        .store()
        .unwrap()
        .source_refresh_fence(&row.id)
        .unwrap();
    let original = source_connection::runtime_key(row)
        .unwrap()
        .and_then(|slot| slot.authorization_revision);
    assert_eq!(original.is_some(), provider == Provider::GoogleUltra);
    let different = grant(&next, provider, 2, 2).encode().unwrap();
    assert!(
        save_source_key(state, &next, &different, SourceKeyChange::GrantRenew)
            .await
            .is_err()
    );
    state
        .store()
        .unwrap()
        .ensure_source_refresh_current(&before)
        .unwrap();
    let sealed = grant(&next, provider, 1, 2).encode().unwrap();
    let change = if provider == Provider::Claude {
        recover_checkpoint(state, row).await;
        return;
    } else if provider.renewable() {
        claim(state, row, provider);
        SourceKeyChange::PartnerRefresh
    } else if identified(provider) {
        SourceKeyChange::GrantRenew
    } else {
        assert!(
            save_source_key(state, &next, &sealed, SourceKeyChange::GrantRenew)
                .await
                .is_err()
        );
        return;
    };
    save_source_key(state, &next, &sealed, change)
        .await
        .unwrap();
    assert!(
        state
            .store()
            .unwrap()
            .ensure_source_refresh_current(&before)
            .is_err()
    );
    assert!(source_connection::stored_key(row).unwrap().is_none());
    let key = source_connection::stored_key(&next).unwrap().unwrap();
    assert!(key.ends_with("private-fixture-2"));
    if provider == Provider::GoogleUltra {
        let read_revision = || {
            source_connection::runtime_key(&next)
                .unwrap()
                .unwrap()
                .authorization_revision
                .unwrap()
        };
        assert!(Some(read_revision()) == original);
        let mut reissued: serde_json::Value = serde_json::from_str(&sealed).unwrap();
        reissued["authorization_revision"] = json!(vec![2_u8; 16]);
        save_source_key(
            state,
            &next,
            &reissued.to_string(),
            SourceKeyChange::GrantRenew,
        )
        .await
        .unwrap();
        assert!(Some(read_revision()) != original);
        assert!(source_connection::stored_key(&next).unwrap().unwrap() == key);
    }
}

async fn membership(
    state: &DesktopState,
    rows: &[&ProviderSourceRecord],
    in_pool: bool,
) -> Option<ErrorCode> {
    use crate::local_pool::commands::pool::{PoolMembershipInput, apply_local_pool_membership};
    let input = PoolMembershipInput {
        account_ids: Vec::new(),
        source_ids: rows.iter().map(|row| row.id.clone()).collect(),
        in_pool,
    };
    apply_local_pool_membership(input, state)
        .await
        .err()
        .map(|err| err.code)
}

async fn verified_slots(
    state: &DesktopState,
    provider: Provider,
) -> std::result::Result<(), &'static str> {
    let app = Application::desktop(provider).unwrap();
    let policy = json!(app.connector_info(Access::Desktop).unwrap());
    assert_eq!(policy["grant_policy"]["capacity_scope"], "principal");
    let create = async |owner: u8, verified: bool| {
        let id = format!("source_{}", Uuid::new_v4().simple());
        let expiry = zenith_relay_core::unix_time_ms() + 600_000;
        let mut row = new_source(&app, id, None, expiry).unwrap();
        row.models = vec!["model".into()];
        let grant = sealed_grant(&row, provider, owner, owner, verified);
        let token = grant.token(&row.id, &app).unwrap();
        let row = edit::prepare_new(state, row, token, None).await.unwrap();
        let saved = save_source_key(
            state,
            &row,
            &grant.encode().unwrap(),
            SourceKeyChange::GrantCreate,
        )
        .await;
        if let Err(err) = saved {
            assert_eq!(LocalPoolError::from(err).code, ErrorCode::Conflict);
            assert!(secret_store::load(&row.secret_ref).unwrap().is_none());
            return None;
        }
        Some(row)
    };
    let mut first = create(1, true).await.unwrap();
    let second = create(2, true).await.unwrap();
    assert!(create(1, true).await.is_none());
    let shared = create(3, false).await.unwrap();
    let other = create(4, false).await.unwrap();
    let conflict = Some(ErrorCode::Conflict);
    assert_eq!(membership(state, &[&first, &shared], true).await, conflict);
    assert_eq!(membership(state, &[&shared, &other], true).await, conflict);
    assert!(
        state
            .store()
            .unwrap()
            .sources()
            .iter()
            .all(|row| !row.in_pool)
    );
    first.priority = 7;
    state.store().unwrap().upsert_source(first.clone()).unwrap();
    assert_eq!(membership(state, &[&first, &second], true).await, None);
    assert_eq!(membership(state, &[&shared], true).await, conflict);
    if matches!(provider, Provider::KimiAi | Provider::KimiCom) {
        let mut plan = first.clone();
        plan.id = format!("source_{}", Uuid::new_v4().simple());
        plan.secret_ref = format!("source:{}", plan.id);
        let access = plan.key_access.as_mut().unwrap();
        access.connector = KeyConnector::KimiCode;
        access.grant_expires_at_ms = None;
        let key = "sk-kimi-test-plan";
        save_source_key(state, &plan, key, SourceKeyChange::Create)
            .await
            .unwrap();
        assert_eq!(membership(state, &[&plan], true).await, conflict);
        plan.in_pool = true;
        assert!(
            source_connection::validate_subscription_slot(state.store().unwrap().sources(), &plan)
                .is_err()
        );
        source_connection::delete_source(state, &plan.id)
            .await
            .unwrap();
    }

    let target = LoginTarget::capture(state, KeyConnector::Partner(provider), None).unwrap();
    let mut fresh = first.clone();
    fresh.id = format!("source_{}", Uuid::new_v4().simple());
    let mut next = sealed_grant(&fresh, provider, 1, 5, true);
    let fence = target.resolve(&next.claim()).unwrap().unwrap();
    let expires = next.expires_at_ms();
    assert!(existing_login(state, fence, &Some("wrong".into()), expires).is_err());
    let (saved, old) = existing_login(state, fence, &None, expires).unwrap();
    assert!(saved.in_pool && saved.priority == 7 && saved.id == first.id);
    let Credential::Partner(old) = old else {
        return Err("expected the original partner grant");
    };
    let mut wrong = sealed_grant(&fresh, provider, 3, 5, true);
    assert!(target.resolve(&wrong.claim()).unwrap().is_none());
    assert!(wrong.reuse_desktop_source(&old).is_err());
    next.reuse_desktop_source(&old).unwrap();
    save_source_key(
        state,
        &saved,
        &next.encode().unwrap(),
        SourceKeyChange::GrantRenew,
    )
    .await
    .unwrap();
    assert!(existing_login(state, fence, &None, expires).is_err());
    let key = |row| source_connection::stored_key(row).unwrap().unwrap();
    assert!(key(&saved).ends_with("fixture-5"));
    assert!(key(&second).ends_with("fixture-2"));
    assert_eq!(membership(state, &[&first, &second], false).await, None);
    assert_eq!(membership(state, &[&shared], true).await, None);
    assert_eq!(membership(state, &[&second], true).await, conflict);
    for row in [first, second, shared, other] {
        source_connection::delete_source(state, &row.id)
            .await
            .unwrap();
    }
    Ok(())
}

#[tokio::test]
async fn partner_vault_restart_switches_renewal_and_revocation()
-> std::result::Result<(), &'static str> {
    let Ok(stage) = std::env::var(CHILD) else {
        let dir = tempfile::Builder::new()
            .prefix("relay-test-grants-")
            .tempdir()
            .unwrap();
        for phase in [
            "enroll",
            "off",
            "interrupt",
            "renew",
            "reopen",
            "verified",
            "defer",
            "mint",
            "replace",
            "check_replacement",
            "copilot_rebind",
            "check_rebind",
            "retired",
        ] {
            let applications = json!(Provider::ALL.map(|provider| {
                let mut entry = registration(provider);
                if provider == Provider::MuseCode {
                    match phase {
                        "defer" | "mint" => entry["login_mode"] = json!("muse_deferred"),
                        "replace" => entry["login_mode"] = json!("muse_replace"),
                        _ => {}
                    }
                }
                if phase != "verified"
                    && matches!(
                        provider,
                        Provider::KimiAi | Provider::KimiCom | Provider::GrokBuild
                    )
                {
                    entry["verify_account"] = json!(false);
                }
                entry
            }))
            .to_string();
            crate::tests::run_isolated_test(
                concat!(
                    module_path!(),
                    "::partner_vault_restart_switches_renewal_and_revocation"
                ),
                |cmd| {
                    cmd.current_dir(dir.path())
                        .env(CHILD, phase)
                        .env_remove("RELAY_AUTH")
                        .env("RELAY_PARTNER_OAUTH", &applications);
                    if phase == "reopen" {
                        // The protected grant and its client survive removal of
                        // the optional installation-level application list.
                        built_in_setup(cmd, Some("fixture"));
                    } else if phase == "off" {
                        let mut auth = json!({});
                        for provider in Provider::ALL {
                            auth[json!(provider).as_str().unwrap()] = json!(false);
                        }
                        cmd.env("RELAY_AUTH", auth.to_string());
                    }
                    cmd.env("RELAY_GOOGLE_ULTRA_CLIENT_SECRET", "fixture")
                        .env("RELAY_GOOGLE_ULTRA_CLIENT_VERSION", "fixture-version");
                },
            )
            .await;
        }
        return Ok(());
    };
    let state = super::super::tests::reopen_vault();
    let _setup = state.setup_guard().await;
    match stage.as_str() {
        "enroll" => {
            let entries = json!(local_partner_connectors().unwrap());
            let entries = entries.as_array().unwrap();
            assert_eq!(entries.len(), Provider::ALL.len());
            for provider in Provider::ALL {
                let entry = entries
                    .iter()
                    .find(|e| e["provider"] == json!(provider))
                    .unwrap();
                assert_eq!(entry["grant_policy"]["route_scope"], "all_listed");
                assert_eq!(entry["upstream"], json!(provider.route().unwrap().upstream));
                assert_eq!(
                    entry["grant_policy"]["capacity_scope"],
                    if identified(provider) {
                        "principal"
                    } else {
                        "issuer"
                    }
                );
                assert_eq!(entry["method"]["id"], provider.connector_id());
                enroll(&state, provider).await;
            }
        }
        "off" => {
            assert!(local_partner_connectors().unwrap().is_empty());
            check_inventory(&state, false);
        }
        "interrupt" => {
            let rows = check_inventory(&state, true);
            let claude = rows
                .iter()
                .find(|row| {
                    row.key_access.unwrap().connector == KeyConnector::Partner(Provider::Claude)
                })
                .unwrap();
            fail_checkpoint(&state, claude).await;
        }
        "renew" => {
            let rows = state.store().unwrap().sources().to_vec();
            assert_eq!(rows.len(), Provider::ALL.len());
            for source in rows {
                let KeyConnector::Partner(provider) = source.key_access.unwrap().connector else {
                    return Err("expected a partner grant");
                };
                replace(&state, &source, provider).await;
            }
        }
        "reopen" => {
            for source in check_inventory(&state, true) {
                source_connection::delete_source(&state, &source.id)
                    .await
                    .unwrap();
                assert!(secret_store::load(&source.secret_ref).unwrap().is_none());
            }
        }
        "verified" => {
            for provider in [Provider::KimiAi, Provider::KimiCom, Provider::GrokBuild] {
                verified_slots(&state, provider).await?;
            }
        }
        "defer" => {
            let provider = Provider::MuseCode;
            let app = Application::desktop(provider)?;
            let id = format!("source_{}", Uuid::new_v4().simple());
            let mut row = new_source(&app, id, None, partner::PENDING_MUSE_KEY).unwrap();
            row.normalize();
            let sealed = grant(&row, provider, 1, 1).encode()?;
            save_source_key(&state, &row, &sealed, SourceKeyChange::GrantCreate)
                .await
                .unwrap();
            assert!(membership(&state, &[&row], true).await.is_some());
        }
        "mint" | "replace" | "check_replacement" => {
            let mut row = state.store().unwrap().sources()[0].clone();
            assert!(!row.in_pool);
            let status = source_connection::grant::authorization(&state.store().unwrap(), &row.id)
                .unwrap()
                .unwrap();
            let info = json!(status);
            assert!(!info.to_string().contains("private-"));
            let provider = Provider::MuseCode;
            if stage == "check_replacement" {
                assert_eq!(info["renewalState"], "current");
                assert!(row.models.is_empty() && row.last_test_status.is_none());
                assert!(row.protocol_bindings.iter().all(|b| b.model_ids.is_empty()));
                assert_eq!(row.protocol_config.revision, 8);
                assert_eq!(row.allowed_models, ["old-model"]);
                assert!(
                    source_connection::stored_key(&row)
                        .unwrap()
                        .unwrap()
                        .ends_with("fixture-3")
                );
                source_connection::delete_source(&state, &row.id)
                    .await
                    .unwrap();
                return Ok(());
            }
            let (generation, change) = if stage == "mint" {
                assert_eq!(info["renewalState"], "pending_key");
                assert!(info["expiresAtMs"].is_null());
                assert!(source_connection::stored_key(&row).unwrap().is_none());
                claim(&state, &row, provider);
                row.models = vec!["old-model".into()];
                row.allowed_models = row.models.clone();
                row.protocol_bindings = row.effective_protocol_bindings().unwrap();
                row.protocol_config.revision = 7;
                row.last_test_status = Some("ok".into());
                (2, SourceKeyChange::PartnerRefresh)
            } else {
                assert_eq!(info["subscriptionActive"], true);
                assert_eq!(row.models, ["old-model"]);
                assert_eq!(row.protocol_config.revision, 7);
                (3, SourceKeyChange::MuseReplace)
            };
            row.key_access.as_mut().unwrap().grant_expires_at_ms =
                Some(zenith_relay_core::unix_time_ms() + 600_000);
            let sealed = grant(&row, provider, 1, generation).encode()?;
            assert!(
                save_source_key(&state, &row, &sealed, SourceKeyChange::GrantRenew)
                    .await
                    .is_err()
            );
            save_source_key(&state, &row, &sealed, change)
                .await
                .unwrap();
        }
        "copilot_rebind" => {
            let provider = Provider::Copilot;
            let app = Application::desktop(provider)?;
            let id = format!("source_{}", Uuid::new_v4().simple());
            let mut row =
                new_source(&app, id, None, zenith_relay_core::unix_time_ms() + 600_000).unwrap();
            row.normalize();
            row.models = vec!["old-model".into()];
            row.last_test_status = Some("manual".into());
            row.protocol_config.revision = 7;
            let old = grant(&row, provider, 1, 1).encode()?;
            save_source_key(&state, &row, &old, SourceKeyChange::GrantCreate)
                .await
                .unwrap();
            let before = state
                .store()
                .unwrap()
                .source_refresh_fence(&row.id)
                .unwrap();
            row.base_url = "https://api.business.githubcopilot.com".into();
            let issued = |owner| {
                let encoded = grant(&row, provider, owner, 2).encode().unwrap();
                let mut value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
                value["authorization_revision"] = json!(vec![7_u8; 16]);
                value["credential"] =
                    json!("relay-grant-v1:github.copilot_device@business:private-fixture-2");
                value.to_string()
            };
            for (change, owner) in [
                (SourceKeyChange::GrantRenew, 1),
                (SourceKeyChange::PartnerRefresh, 1),
                (SourceKeyChange::CopilotRebind, 2),
            ] {
                assert!(
                    save_source_key(&state, &row, &issued(owner), change)
                        .await
                        .is_err()
                );
                state
                    .store()
                    .unwrap()
                    .ensure_source_refresh_current(&before)
                    .unwrap();
                assert!(state.store().unwrap().source(&row.id).unwrap().base_url != row.base_url);
            }
            save_source_key(&state, &row, &issued(1), SourceKeyChange::CopilotRebind)
                .await
                .unwrap();
            assert!(
                state
                    .store()
                    .unwrap()
                    .ensure_source_refresh_current(&before)
                    .is_err()
            );
        }
        "check_rebind" => {
            let row = state.store().unwrap().sources()[0].clone();
            assert_eq!(row.base_url, "https://api.business.githubcopilot.com");
            assert!(!row.in_pool && row.models.is_empty() && row.last_test_status.is_none());
            assert_eq!(row.protocol_config.revision, 8);
            assert!(row.protocol_config.capabilities.is_empty());
            assert!(row.protocol_bindings.iter().all(|b| b.model_ids.is_empty()));
            let token = source_connection::stored_key(&row).unwrap().unwrap();
            assert!(token.contains("@business:private-fixture-2"));
            source_connection::delete_source(&state, &row.id)
                .await
                .unwrap();
        }
        "retired" => assert!(state.store().unwrap().sources().is_empty()),
        _ => return Err("unknown fixture stage"),
    }
    Ok(())
}
