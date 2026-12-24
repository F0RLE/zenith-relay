use crate::local_pool::{
    error::Result,
    models::{AccountRouteGroup, GatewaySettings, LocalAccountRecord},
    state::{AccountCredentialFacts, DesktopState},
    store::LocalPoolStore,
};
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use zenith_relay_core::accounts::{AccountAuthState, AccountHealthState};
use zenith_relay_core::{
    accounts::linked_quota::shares_quota,
    automations::reset_resources::{self, ResetScope, ResetTarget},
    providers::chatgpt::connector::reset_credits::supports_reset_credits,
};

pub(in crate::local_pool) fn linked_credential_facts<'a>(
    state: &DesktopState,
    store: &'a LocalPoolStore,
    account_ids: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Option<AccountCredentialFacts>>> {
    state.scoped_account_credential_facts(linked_credential_scope(
        store.gateway(),
        store.accounts(),
        account_ids,
    ))
}

fn linked_credential_scope<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    account_ids: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = &'a str> + 'a {
    let mut scope = HashSet::new();
    for id in account_ids {
        if !scope.contains(id) {
            scope.extend(settings.account_route_scope(id).connection_ids());
        }
    }
    accounts
        .iter()
        .map(|record| record.account.id.as_str())
        .filter(move |id| scope.contains(id))
}

pub(in crate::local_pool) fn linked_account_connections<'a>(
    group: &'a AccountRouteGroup,
    requesting_id: &'a str,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
) -> impl Iterator<Item = (&'a LocalAccountRecord, AccountCredentialFacts)> + 'a {
    accounts.iter().filter_map(move |record| {
        let id = &record.account.id;
        if id == requesting_id || !group.contains(id) {
            return None;
        }
        let facts = *credentials.get(id)?.as_ref()?;
        Some((record, facts))
    })
}

pub(in crate::local_pool) fn can_monitor_linked_quota(
    record: &LocalAccountRecord,
    facts: AccountCredentialFacts,
) -> bool {
    shares_quota(facts.oauth_client_kind)
        && (facts.has_oauth || facts.agent_identity)
        && !record.account.draining
        && record.can_monitor_quota()
}

pub(in crate::local_pool) fn can_read_linked_quota(
    record: &LocalAccountRecord,
    facts: AccountCredentialFacts,
    now_ms: u64,
) -> bool {
    can_monitor_linked_quota(record, facts)
        && facts
            .access_only_expiry_ms()
            .is_none_or(|expiry| expiry > now_ms)
}

/// Stored metadata may be historical. Quota decisions apply their own
/// observation and window freshness checks after this connection gate.
pub(in crate::local_pool) fn can_share_linked_metadata(
    record: &LocalAccountRecord,
    facts: AccountCredentialFacts,
    now_ms: u64,
) -> bool {
    can_read_linked_quota(record, facts, now_ms) && record.account.candidate_health().is_eligible()
}

fn reset_capability(
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
) -> impl Fn(&LocalAccountRecord, ResetScope) -> bool + '_ {
    move |record, scope| {
        let facts = credentials.get(&record.account.id).and_then(Option::as_ref);
        match scope {
            // A standalone ledger has no competing reader. The saved connector
            // establishes capability; dispatch still fences current authorization.
            ResetScope::Standalone => facts
                .map(|facts| facts.oauth_client_kind)
                .or(record.oauth_client_kind)
                .is_some_and(supports_reset_credits),
            ResetScope::Linked => facts.is_some_and(|facts| {
                supports_reset_credits(facts.oauth_client_kind)
                    && (facts.has_oauth || facts.agent_identity)
            }),
        }
    }
}

pub(crate) fn weekly_reset_member<'a>(
    settings: &GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    reader: &LocalAccountRecord,
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
) -> Option<&'a LocalAccountRecord> {
    reset_resources::reset_member(
        &settings.account_routes,
        accounts,
        reader,
        reset_capability(credentials),
    )
}

pub(crate) fn weekly_reset_targets<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
) -> impl Iterator<Item = ResetTarget<'a, LocalAccountRecord>> + 'a {
    reset_resources::reset_targets(
        &settings.account_routes,
        accounts,
        reset_capability(credentials),
    )
}

#[cfg(test)]
pub(in crate::local_pool) mod tests {
    use super::*;
    use crate::local_pool::refresh::tests::account;
    use zenith_relay_core::providers::chatgpt::OAuthClientKind;

    #[test]
    fn linked_credential_scope_only_reads_saved_members_of_requested_groups() {
        let records: Vec<_> = ["unrelated", "native", "selected", "standalone"]
            .into_iter()
            .map(|id| {
                let mut record = account();
                record.account.id = id.into();
                record
            })
            .collect();
        let settings = GatewaySettings {
            account_routes: vec![AccountRouteGroup {
                account_ids: vec!["selected".into(), "discarded".into(), "native".into()],
                selected_account_id: "selected".into(),
                notes_account_id: None,
            }],
            ..Default::default()
        };
        let scope: Vec<_> = linked_credential_scope(
            &settings,
            &records,
            ["selected", "native", "standalone", "unknown"],
        )
        .collect();
        assert_eq!(scope, ["native", "selected", "standalone"]);
    }

    #[test]
    fn standalone_ledger_keeps_capability_separate_from_credential_availability() {
        let mut reader = account();
        reader.account.in_pool = true;
        let settings = GatewaySettings::default();
        let facts = HashMap::new();
        for (kind, eligible) in [
            (Some(OAuthClientKind::Codex), true),
            (Some(OAuthClientKind::Siwc), false),
            (None, false),
        ] {
            reader.oauth_client_kind = kind;
            let records = std::slice::from_ref(&reader);
            assert_eq!(
                weekly_reset_member(&settings, records, &reader, &facts).is_some(),
                eligible
            );
            assert_eq!(
                weekly_reset_targets(&settings, records, &facts)
                    .next()
                    .is_some(),
                eligible
            );
        }
    }

    pub(in crate::local_pool) fn native_facts(
        accounts: &[LocalAccountRecord],
    ) -> HashMap<String, Option<AccountCredentialFacts>> {
        accounts
            .iter()
            .map(|account| {
                (
                    account.account.id.clone(),
                    Some(AccountCredentialFacts {
                        credit_balance_key: None,
                        oauth_client_kind: OAuthClientKind::Codex,
                        has_oauth: true,
                        has_refresh_token: true,
                        gateway_binding_available: false,
                        plan_use_enabled: true,
                        expires_at_ms: None,
                        agent_identity: false,
                        has_provider_account_id: true,
                        has_account_proxy: false,
                        account_proxy_valid: false,
                        bypass_common_proxy: false,
                    }),
                )
            })
            .collect()
    }

    #[test]
    fn linked_metadata_gate_does_not_require_pool_membership_or_fresh_quota() {
        use zenith_relay_core::{error_codes, quota::QuotaErrorState};
        use {AccountAuthState as Auth, AccountHealthState as Health};

        let mut record = account();
        record.account.in_pool = false;
        record.account.quota.error = Some(QuotaErrorState::new("quota_timeout", 1));
        let facts = native_facts(std::slice::from_ref(&record))[&record.account.id].unwrap();
        assert!(can_share_linked_metadata(&record, facts, 100));

        for (enabled, draining, health, auth) in [
            (false, false, Health::Healthy, Auth::Active),
            (true, true, Health::Healthy, Auth::Active),
            (true, false, Health::Blocked, Auth::Active),
            (true, false, Health::Unhealthy, Auth::Active),
            (true, false, Health::Healthy, Auth::Error),
        ] {
            let mut unavailable = record.clone();
            unavailable.account.enabled = enabled;
            unavailable.account.draining = draining;
            unavailable.account.health = health;
            unavailable.account.auth_state = auth;
            assert!(!can_share_linked_metadata(&unavailable, facts, 100));
        }
        record.account.last_error_code =
            Some(error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED.into());
        assert!(can_monitor_linked_quota(&record, facts));
        assert!(!can_share_linked_metadata(&record, facts, 100));
    }

    #[test]
    fn route_degradation_preserves_reset_eligibility_without_enabling_generation_wakes() {
        let mut member = account();
        member.account.in_pool = true;
        member.account.health = AccountHealthState::Degraded;
        member.account.last_error_code = Some("upstream_route_degraded".into());
        let records = vec![member];
        let credentials = native_facts(&records);
        let settings = GatewaySettings::default();
        assert!(weekly_reset_member(&settings, &records, &records[0], &credentials).is_some());
        assert!(!records[0].account.is_wake_eligible());
        assert_eq!(records[0].account.health, AccountHealthState::Degraded);

        for gate in 0..9 {
            let mut blocked = records.clone();
            let account = &mut blocked[0].account;
            match gate {
                0 => account.enabled = false,
                1 => account.draining = true,
                2 => account.in_pool = false,
                3 => {
                    account.auth_state = AccountAuthState::RequiresReauth(
                        zenith_relay_core::accounts::ReauthReason::InvalidGrant,
                    )
                }
                4 => account.health = AccountHealthState::Unknown,
                5 => account.health = AccountHealthState::Unhealthy,
                6 => account.health = AccountHealthState::Blocked,
                7 => account.last_error_code = None,
                _ => account.last_error_code = Some("quota_refresh_failed".into()),
            }
            assert!(
                weekly_reset_member(&settings, &blocked, &blocked[0], &credentials).is_none(),
                "gate {gate}"
            );
        }
    }

    #[test]
    fn linked_reset_elects_one_native_reader_without_requiring_prior_quota() {
        let mut selected = account();
        selected.account.id = "selected".into();
        selected.account.in_pool = true;
        let mut reader = selected.clone();
        reader.account.id = "native-a".into();
        reader.account.in_pool = false;
        let mut alternate = reader.clone();
        alternate.account.id = "native-b".into();
        let mut records = vec![selected, reader, alternate];
        let mut credentials = native_facts(&records);
        credentials
            .get_mut("selected")
            .unwrap()
            .as_mut()
            .unwrap()
            .oauth_client_kind = OAuthClientKind::Siwc;
        let mut settings = GatewaySettings {
            account_routes: vec![AccountRouteGroup {
                account_ids: records
                    .iter()
                    .map(|record| record.account.id.clone())
                    .collect(),
                selected_account_id: "selected".into(),
                notes_account_id: None,
            }],
            ..Default::default()
        };
        let capability = reset_capability(&credentials);
        let mut checked = Vec::new();
        assert_eq!(
            reset_resources::reset_targets(&settings.account_routes, &records, |record, scope| {
                checked.push(record.account.id.clone());
                capability(record, scope)
            })
            .count(),
            1
        );
        checked.sort_unstable();
        assert_eq!(checked, ["native-a", "native-b", "selected"]);

        let owners = |settings: &GatewaySettings, records: &[LocalAccountRecord]| {
            let single: Vec<_> = records
                .iter()
                .filter_map(|reader| {
                    weekly_reset_member(settings, records, reader, &credentials)
                        .map(|selected| (reader.account.id.as_str(), selected.account.id.as_str()))
                })
                .collect();
            let batch: Vec<_> = weekly_reset_targets(settings, records, &credentials)
                .map(|target| {
                    (
                        target.reader.account.id.as_str(),
                        target.selected.account.id.as_str(),
                    )
                })
                .collect();
            assert_eq!(batch, single);
            batch
                .into_iter()
                .map(|(id, _)| id.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(owners(&settings, &records), ["native-a"]);
        records.swap(1, 2);
        assert_eq!(owners(&settings, &records), ["native-a"]);
        records[2].account.enabled = false;
        assert_eq!(owners(&settings, &records), ["native-b"]);
        records[0].account.in_pool = false;
        assert!(owners(&settings, &records).is_empty());
        records[1].account.in_pool = true;
        records[2].account.enabled = true;
        settings.account_routes[0].selected_account_id = "native-b".into();
        assert_eq!(owners(&settings, &records), ["native-b"]);
        records[1].account.auth_state = AccountAuthState::RequiresReauth(
            zenith_relay_core::accounts::ReauthReason::InvalidGrant,
        );
        assert!(owners(&settings, &records).is_empty());
    }

    #[test]
    fn linked_reader_requires_an_explicit_usable_selected_pool_member() {
        let mut reader = account();
        reader.account.id = "reader".into();
        reader.account.in_pool = false;
        let mut selected = reader.clone();
        selected.account.id = "selected".into();
        selected.account.in_pool = true;
        let settings = GatewaySettings {
            account_routes: vec![AccountRouteGroup {
                account_ids: vec![reader.account.id.clone(), selected.account.id.clone()],
                selected_account_id: selected.account.id.clone(),
                notes_account_id: None,
            }],
            ..Default::default()
        };
        let credentials = native_facts(std::slice::from_ref(&reader));
        let mut records = vec![reader, selected];
        assert_eq!(
            weekly_reset_member(&settings, &records, &records[0], &credentials)
                .map(|record| record.account.id.as_str()),
            Some("selected")
        );
        assert!(
            weekly_reset_member(
                &GatewaySettings::default(),
                &records,
                &records[0],
                &credentials,
            )
            .is_none()
        );
        for record in &mut records {
            record.account.health = AccountHealthState::Degraded;
            record.account.last_error_code = Some("upstream_route_degraded".into());
        }
        assert_eq!(
            weekly_reset_member(&settings, &records, &records[0], &credentials)
                .map(|record| record.account.id.as_str()),
            Some("selected")
        );
        for gate in 0..5 {
            let mut blocked = records.clone();
            match gate {
                0 => blocked[1].account.in_pool = false,
                1 => blocked[1].account.enabled = false,
                2 => blocked[1].account.draining = true,
                3 => blocked[0].account.enabled = false,
                _ => blocked[0].account.draining = true,
            }
            assert!(weekly_reset_member(&settings, &blocked, &blocked[0], &credentials).is_none());
        }
        assert!(!records[0].account.in_pool);
    }
}
