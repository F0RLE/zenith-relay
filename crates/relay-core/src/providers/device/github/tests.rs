use super::*;
use crate::accounts::SecretBackendError;
use crate::providers::connectors::{account_sign_in, eligible_pool_grant, personal_connector};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Memory(RefCell<Option<String>>, Cell<bool>);
impl SecretBackend for Memory {
    fn save(&self, slot: &str, value: &str) -> Result<(), SecretBackendError> {
        assert_eq!(slot, SLOT);
        if self.1.replace(false) {
            return Err(SecretBackendError);
        }
        self.0.replace(Some(value.into()));
        Ok(())
    }
    fn load(&self, slot: &str) -> Result<Option<String>, SecretBackendError> {
        assert_eq!(slot, SLOT);
        Ok(self.0.borrow().clone())
    }
    fn delete(&self, slot: &str) -> Result<(), SecretBackendError> {
        assert_eq!(slot, SLOT);
        self.0.take();
        Ok(())
    }
}

fn grant(id: u64, ttl: u64) -> PersonalGrant {
    let now = crate::unix_time_ms();
    PersonalGrant(
        Slot {
            client: "fixture".into(),
            user: User {
                id,
                login: "tester".into(),
            },
            tokens: TokenSet {
                access: format!("gho_test_{ttl}"),
                expires: now + ttl,
                refresh: format!("ghr_test_{ttl}"),
                refresh_expires: now + 1_000_000,
            },
            renewing: false,
            proxy_id: None,
            profile_id: Some(crate::providers::attempts::nonce()),
        },
        vec![],
    )
}

#[tokio::test]
async fn tls_device_grant_and_rotating_renewal_only_use_the_application_and_private_slot() {
    use serde_json::json;
    let tokens = |suffix: &str, ttl: u64| {
        json!({
            "token_type":"bearer","scope":"","access_token":format!("gho_{suffix}"),
            "refresh_token":format!("ghr_{suffix}"),"expires_in":ttl,"refresh_token_expires_in":7200
        })
    };
    let (http, captured) = crate::providers::auth_fixture::peer(vec![
        (
            "github.com",
            "POST /login/device/code",
            200,
            json!({
                "device_code":"a".repeat(40), "user_code":"ABCD-1234",
                "verification_uri":"https://github.com/login/device", "expires_in":900
            }),
        ),
        (
            "github.com",
            "POST /login/oauth/access_token",
            200,
            tokens("initial", 75),
        ),
        (
            "api.github.com",
            "GET /user",
            200,
            json!({"id":11,"login":"fixture-user"}),
        ),
        (
            "github.com",
            "POST /login/oauth/access_token",
            200,
            tokens("next", 3600),
        ),
    ])
    .await;
    let (start, body) = Attempt::challenge(
        "fixture",
        &http,
        DEVICE,
        "offline_access",
        Default::default(),
    )
    .await
    .unwrap();
    let (mut login, prompt) = SignIn::challenge("fixture".into(), start, &body).unwrap();
    login.0.next = Instant::now();
    let grant = login
        .poll_with(&prompt.attempt_id, || Ok(http.clone()))
        .await
        .unwrap()
        .unwrap();
    let store = Memory::default();
    let mut owner = Connection::default();
    let before = Connection::binding(&store, "fixture").unwrap();
    let profile = owner
        .finish(&store, "fixture", &before, None, grant)
        .unwrap();
    assert_eq!(profile.login, "fixture-user");
    let next = owner
        .current(&store, "fixture", async |old| old.renew_with(&http).await)
        .await
        .unwrap();
    assert_eq!(next.0.tokens.access, "gho_next");
    assert_eq!(next.0.tokens.refresh, "ghr_next");
    let requests = captured.await.unwrap();
    assert_eq!(requests[0].form()["scope"], "offline_access");
    assert_eq!(requests[1].form()["device_code"], "a".repeat(40));
    assert!(requests[2].headers.contains("Bearer gho_initial"));
    let renewal = requests[3].form();
    assert_eq!(renewal.len(), 3);
    assert_eq!(renewal["client_id"], "fixture");
    assert_eq!(renewal["grant_type"], "refresh_token");
    assert_eq!(renewal["refresh_token"], "ghr_initial");
}

#[test]
fn copilot_inventory_requires_a_current_bound_nonrotating_grant() {
    let store = Memory::default();
    let mut connection = Connection::default();
    connection
        .connect(&store, "fixture", grant(7, 70_000))
        .unwrap();
    let original = Connection::binding(&store, "fixture").unwrap();
    assert!(Connection::copilot_probe(&store, "fixture", &original).is_ok());
    assert!(Connection::copilot_probe(&store, "another", &original).is_err());
    connection
        .connect(&store, "fixture", grant(7, 80_000))
        .unwrap();
    assert_eq!(
        Connection::copilot_probe(&store, "fixture", &original).err(),
        Some(MISMATCH)
    );
    let mut renewing = grant(7, 10_000);
    renewing.0.renewing = true;
    store.save(SLOT, &renewing.encode().unwrap()).unwrap();
    let marker = Connection::binding(&store, "fixture").unwrap();
    assert_eq!(
        Connection::copilot_probe(&store, "fixture", &marker).err(),
        Some(RECONNECT)
    );
    connection.disconnect(&store).unwrap();
    assert!(Connection::copilot_probe(&store, "fixture", &original).is_err());
}

#[test]
fn private_approval_and_public_key_routes_are_not_interchangeable() {
    assert_eq!(
        personal_connector("github.device"),
        Some(&GitHub.descriptor())
    );
    assert!(account_sign_in("github.device", None).is_none());
    assert!(!eligible_pool_grant(GitHub, "fixture", &grant(7, 700_000)));
    for key in ["gho_test", "ghr_test", "ghu_test"] {
        assert!(crate::providers::keys::not_metered_key(key.as_bytes()));
    }
    let store = Memory::default();
    let mut connection = Connection::default();
    let profile = connection
        .connect(&store, "fixture", grant(7, 700_000))
        .unwrap();
    let public = serde_json::to_string(&profile).unwrap();
    assert!(public.contains("tester"));
    assert!(!public.contains("gho_") && !public.contains("ghr_"));
    assert!(
        connection
            .connect(&store, "fixture", grant(9, 700_000))
            .is_err()
    );
    assert!(connection.profile(&store, "foreign").is_err());
    assert!(
        Connection::default()
            .profile(&store, "fixture")
            .unwrap()
            .is_some()
    );
    connection.disconnect(&store).unwrap();
    assert!(connection.profile(&store, "fixture").unwrap().is_none());
}

#[tokio::test]
async fn personal_accounts_survive_selection_rename_refresh_and_targeted_removal() {
    let store = Memory::default();
    let mut old = grant(128772, 800_000);
    old.0.profile_id = None;
    old.0.proxy_id = Some("proxy".into());
    store.save(SLOT, &old.encode().unwrap()).unwrap();
    let mut connection = Connection::default();
    let binding = || Connection::binding(&store, "fixture").unwrap();
    let before = binding();
    let second = connection
        .enroll(&store, "fixture", &before, None, grant(998871, 12_000))
        .unwrap();
    assert!(
        connection
            .enroll(&store, "fixture", &before, None, grant(3, 12_000))
            .is_err()
    );
    assert!(
        connection
            .finish(&store, "fixture", &binding(), None, grant(3, 12_000))
            .is_err()
    );
    assert!(connection.disconnect(&store).is_err());
    let profiles = || Connection::profiles(&store, "fixture").unwrap();
    assert_eq!(profiles().len(), 2);
    let public = serde_json::to_value(profiles()).unwrap();
    for row in public.as_array().unwrap() {
        assert_eq!(row.as_object().unwrap().len(), 5);
        for field in [
            "profileId",
            "selected",
            "login",
            "expiresAtMs",
            "signInRequired",
        ] {
            assert!(row.get(field).is_some());
        }
    }
    let stale = binding();
    let failed = connection
        .current(&store, "fixture", async |_| {
            store.1.set(true);
            Ok(grant(998871, 500_000))
        })
        .await;
    assert_eq!(failed.err(), Some(STORAGE));
    connection.select(&store, "fixture", "legacy").unwrap();
    assert!(Connection::copilot_probe(&store, "fixture", &stale).is_err());
    assert_eq!(binding().proxy_id.as_deref(), Some("proxy"));
    let mut reopened = Connection::default();
    reopened
        .select(&store, "fixture", &second.profile_id)
        .unwrap();
    let saved = Connection::load(&store, "fixture").unwrap().unwrap();
    assert_eq!(saved.0.tokens.access, "gho_test_500000");
    assert_eq!(saved.1[0].tokens.access, old.0.tokens.access);
    assert!(
        reopened
            .enroll(&store, "fixture", &binding(), None, grant(128772, 900_000))
            .is_err()
    );
    let mut same = grant(128772, 900_000);
    same.0.user.login = "renamed".into();
    let profile = reopened
        .enroll(&store, "fixture", &binding(), Some("proxy".into()), same)
        .unwrap();
    assert_eq!(profile.profile_id, "legacy");
    assert_eq!(profile.login, "renamed");
    assert_eq!(profiles().len(), 2);
    assert!(
        reopened
            .disconnect_selected(&store, Some(&second.profile_id))
            .is_err()
    );
    reopened
        .disconnect_selected(&store, Some("legacy"))
        .unwrap();
    assert_eq!(profiles().len(), 1);
    assert_eq!(profiles()[0].profile.profile_id, second.profile_id);
    reopened.disconnect(&store).unwrap();
    assert!(profiles().is_empty());
}

#[test]
fn pending_success_status_is_not_a_token_and_overbroad_scopes_are_rejected() {
    let mut body = serde_json::json!({
        "device_code":"a".repeat(40), "verification_uri":"https://github.com/login/device",
        "user_code":"ABCD-EFGH", "expires_in":900, "interval":5,
    });
    let challenge = |value: &serde_json::Value| {
        SignIn::challenge(
            "fixture".into(),
            Instant::now(),
            value.to_string().as_bytes(),
        )
    };
    let (mut sign_in, public) = challenge(&body).unwrap();
    assert!(
        !serde_json::to_string(&public)
            .unwrap()
            .contains(&"a".repeat(40))
    );
    body["verification_uri"] = "https://example.test/login/device".into();
    assert!(challenge(&body).is_err());
    let attempt = &mut sign_in.0;
    for (data, expected) in [
        (r#"{"error":"authorization_pending"}"#, 5),
        (r#"{"error":"slow_down","interval":19}"#, 19),
    ] {
        attempt.next = Instant::now();
        let Step::Send(poll) = attempt.claim(&public.attempt_id).unwrap() else {
            unreachable!()
        };
        let reply = Reply {
            id: poll.id,
            outcome: decode(200, data.as_bytes(), 100),
        };
        assert_eq!(attempt.accept_typed(reply).unwrap().err(), Some(expected));
    }
    let mut token = serde_json::json!({
        "access_token":"gho_fixture", "token_type":"bearer", "refresh_token":"ghr_fixture",
        "expires_in":28800, "refresh_token_expires_in":15897600, "scope":"repo"
    });
    assert!(decode(200, token.to_string().as_bytes(), 100).is_err());
    token["scope"] = "".into();
    assert!(matches!(
        decode(200, token.to_string().as_bytes(), 100),
        Ok(Outcome::Authorized(_))
    ));
    assert!(decode(403, token.to_string().as_bytes(), 100).is_err());
    assert!(decode(200, br#"{"error":"access_denied"}"#, 100).is_err());
    attempt.expires = Instant::now();
    assert!(attempt.claim(&public.attempt_id).is_err());
}

#[tokio::test]
async fn a_rotated_pair_is_saved_once_and_an_interrupted_rotation_is_not_replayed() {
    let store = Memory::default();
    let mut connection = Connection::default();
    connection
        .connect(&store, "fixture", grant(1, 20_000))
        .unwrap();
    let failed = connection
        .current(&store, "fixture", async |_| {
            store.1.set(true);
            Ok(grant(1, 800_000))
        })
        .await;
    assert_eq!(failed.err(), Some(STORAGE));
    let never = async |_| -> Result<PersonalGrant, RenewalError> { panic!("duplicate refresh") };
    let lost = Connection::default()
        .current(&store, "fixture", never)
        .await;
    assert_eq!(lost.err(), Some(RECONNECT));
    let recovered = connection.current(&store, "fixture", never).await.unwrap();
    assert_eq!(recovered.0.tokens.refresh, "ghr_test_800000");
    assert!(
        !Connection::default()
            .profile(&store, "fixture")
            .unwrap()
            .unwrap()
            .sign_in_required
    );
    connection
        .connect(&store, "fixture", grant(1, 20_000))
        .unwrap();
    let deleted = connection
        .current(&store, "fixture", async |_| {
            store.delete(SLOT).unwrap();
            Ok(grant(1, 900_000))
        })
        .await;
    assert_eq!(deleted.err(), Some(MISMATCH));
    assert!(connection.profile(&store, "fixture").unwrap().is_none());
}

#[tokio::test]
async fn only_proven_unsent_refreshes_can_retry_and_reauth_is_revision_bound() {
    let store = Memory::default();
    let mut connection = Connection::default();
    let initial = Connection::binding(&store, "fixture").unwrap();
    let proxy = Some("proxy-one".to_owned());
    connection
        .finish(&store, "fixture", &initial, proxy.clone(), grant(1, 15_000))
        .unwrap();
    let prior = Connection::binding(&store, "fixture").unwrap();
    assert!(prior.connected());
    assert_eq!(prior.proxy_id, proxy);
    assert!(
        connection
            .finish(&store, "fixture", &initial, proxy.clone(), grant(1, 1_000))
            .is_err()
    );
    assert!(
        connection
            .finish(&store, "fixture", &prior, None, grant(1, 1_000))
            .is_err()
    );
    let failure = connection
        .current(&store, "fixture", async |_| Err(RenewalError::NotSent))
        .await;
    assert_eq!(failure.err(), Some(UNAVAILABLE));
    assert!(prior == Connection::binding(&store, "fixture").unwrap());
    let failure = connection
        .current(&store, "fixture", async |_| {
            Err(RenewalError::Consumed(UNAVAILABLE))
        })
        .await;
    assert_eq!(failure.err(), Some(UNAVAILABLE));
    assert!(
        connection
            .profile(&store, "fixture")
            .unwrap()
            .unwrap()
            .sign_in_required
    );
    let stale = Connection::binding(&store, "fixture").unwrap();
    connection.disconnect(&store).unwrap();
    assert!(
        connection
            .finish(&store, "fixture", &stale, proxy, grant(1, 1_000))
            .is_err()
    );
    assert!(store.0.borrow().is_none());
}
