use super::*;
use crate::providers::{
    access::AuthSwitches,
    connectors::{AccountAction::*, AccountHost::*},
};

#[test]
fn every_action_requires_enabled_issuer_and_exact_binding_on_both_hosts() {
    let disabled =
        serde_json::from_str::<AuthSwitches>(r#"{"codex":false,"siwc":false,"excel_bps":false}"#)
            .unwrap();
    for grant in [
        fixture(),
        fixture().with_oauth_client_kind(OAuthClientKind::ExcelBps),
        siwc_fixture(),
    ] {
        let issuer = grant.oauth_client_kind();
        let binding = grant.local_account_id();
        for host in [Desktop, Hosted] {
            for action in [
                Prepare,
                Renew,
                ReadModels,
                ReadQuota,
                ReadSubscription,
                NativeProfile,
                PrepareGatewayBinding,
                GatewayBinding,
                Pool,
            ] {
                let allows = |policy: AuthSwitches, client, id: &str| {
                    policy
                        .authorize_account(host, client, id, &grant, action)
                        .is_ok()
                };
                assert!(!allows(disabled, issuer, binding));
                assert!(!allows(AuthSwitches::default(), issuer, "other"));
                for other in [OAuthClientKind::Codex, OAuthClientKind::Siwc] {
                    if other != issuer {
                        assert!(!allows(AuthSwitches::default(), other, binding));
                    }
                }
                let expected = match action {
                    ReadQuota | ReadSubscription => issuer != OAuthClientKind::Siwc,
                    NativeProfile | PrepareGatewayBinding | GatewayBinding => {
                        host == Desktop && issuer == OAuthClientKind::Codex
                    }
                    Prepare | Renew | ReadModels | Pool => true,
                };
                assert_eq!(
                    allows(AuthSwitches::default(), issuer, binding),
                    expected,
                    "{host:?} {issuer:?} {action:?}"
                );
            }
        }
    }
}

#[test]
fn access_only_native_profile_cannot_renew_or_supply_a_gateway_binding() {
    let mut wire: serde_json::Value =
        serde_json::from_str(&fixture().to_secret_json().unwrap()).unwrap();
    wire["refreshToken"] = serde_json::Value::Null;
    let grant = StoredCodexCredentials::from_secret_json(&wire.to_string()).unwrap();
    assert!(grant.refresh_token().is_none());
    for action in [NativeProfile, PrepareGatewayBinding, GatewayBinding, Renew] {
        assert_eq!(
            AuthSwitches::default()
                .authorize_account(
                    Desktop,
                    grant.oauth_client_kind(),
                    grant.local_account_id(),
                    &grant,
                    action,
                )
                .is_ok(),
            action == NativeProfile
        );
    }
}

#[test]
fn renewable_import_can_prepare_but_not_attach_without_identity() {
    let mut wire: serde_json::Value =
        serde_json::from_str(&fixture().to_secret_json().unwrap()).unwrap();
    wire["idToken"] = serde_json::Value::Null;
    let grant = StoredCodexCredentials::from_secret_json(&wire.to_string()).unwrap();
    assert!(grant.id_token().is_none());
    for action in [PrepareGatewayBinding, GatewayBinding] {
        assert_eq!(
            AuthSwitches::default()
                .authorize_account(
                    Desktop,
                    grant.oauth_client_kind(),
                    grant.local_account_id(),
                    &grant,
                    action,
                )
                .is_ok(),
            action == PrepareGatewayBinding
        );
    }
}

#[test]
fn identity_or_copied_registration_never_grants_plan_use() {
    for copied in [true, false] {
        let grant = siwc_fixture();
        let mut registration = grant.siwc_registration().unwrap().clone();
        if copied {
            registration.requires_reauthentication = true;
        } else {
            registration.scopes = vec!["openid".into()];
        }
        let grant = grant.with_siwc_registration(Some(registration)).unwrap();
        for action in [Prepare, Renew, ReadModels, Pool] {
            assert!(
                AuthSwitches::default()
                    .authorize_account(
                        Desktop,
                        grant.oauth_client_kind(),
                        grant.local_account_id(),
                        &grant,
                        action,
                    )
                    .is_err()
            );
        }
    }
}
