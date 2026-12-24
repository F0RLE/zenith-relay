use super::super::proto::Message;
use super::*;
use crate::providers::keys::KeyAccess;
use crate::providers::partner::{Access, Application, PREFIX, StoredGrant, exchange};
use crate::providers::{auth_fixture, partner};
use crate::scheduler::refresh::http::ManagementHttpScope;
use crate::{SourceBalanceKind, SourceStatsProvider, SourceStatsStatus, WireApi};
use serde_json::json;
use std::sync::Arc;

fn reply(user_id: &str, org_id: Option<&str>, plan: &str, counters: Message) -> Vec<u8> {
    let mut info = Message::default();
    info.bytes(2, plan);
    if let Some(id) = org_id {
        let mut org = Message::default();
        org.bytes(4, id);
        org.bytes(8, "private-organization");
        info.bytes(33, org.0);
    }
    let mut status = counters;
    status.bytes(1, info.0);
    let mut user = Message::default();
    user.bytes(3, "private-name");
    user.bytes(7, "private@example.test");
    user.bytes(13, status.0);
    user.bytes(36, user_id);
    let mut response = Message::default();
    response.bytes(1, user.0);
    response.0
}

fn capacity(owner: &[&str]) -> GrantCapacity {
    GrantCapacity::derive(Provider::Devin.connector_id(), owner)
}

#[test]
fn missing_is_not_zero_and_a_plan_is_not_a_counter() {
    let seat = Seat(capacity(&["user"]));
    let mut dates = Message::default();
    for (tag, seconds) in [(2, 10), (3, 20)] {
        let mut date = Message::default();
        date.number(1, seconds);
        dates.bytes(tag, date.0);
    }
    dates.number(17, 16);
    let bytes = reply("user", None, "private-plan-label", dates);
    let (windows, plan) = seat.read(&bytes, 12_000).unwrap();
    assert!(windows.is_empty());
    assert_eq!(
        json!(plan),
        json!({"tier":"other","startsAtMs":10000,"endsAtMs":20000})
    );
    let mut only_week = Message::default();
    only_week.number(15, 100);
    let (windows, plan) = seat
        .read(&reply("user", None, "", only_week), 12_000)
        .unwrap();
    assert_eq!(plan, None);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].remaining, 10_000);
    assert_eq!(windows[0].reset_at_ms, None);
    assert_eq!(windows[0].period_seconds, Some(604_800));
}

#[test]
fn ambiguous_foreign_or_malformed_seats_never_supply_quota() {
    let seat = Seat(capacity(&["user", "org"]));
    let status = |m| reply("user", Some("org"), "Pro", m);
    let mut repeated = status(Message::default());
    repeated.extend_from_within(..);
    for bytes in [
        repeated,
        vec![],
        reply("peer", Some("org"), "Pro", Message::default()),
        reply("user", Some("peer"), "Pro", Message::default()),
        reply("user", None, "Pro", Message::default()),
        status(Message(vec![0x70, 101])),
        status(Message(vec![0x78, 0, 0x78, 1])),
        status(Message(vec![0x72, 1, 10])),
        status(Message(vec![0x70, 0, 0x88, 1, 9])),
        status(Message(vec![0x70, 0, 0x88, 1, 0xff, 0xff, 0x7f])),
        status(Message(vec![0x12, 2, 8, 20, 0x1a, 2, 8, 10])),
        status(Message(vec![0x12, 2, 8, 0x80])),
    ] {
        assert!(seat.read(&bytes, 10_000).is_err());
    }
    let mut truncated = status(Message::default());
    truncated.pop();
    assert!(seat.read(&truncated, 10_000).is_err());
}

fn source() -> (KeyAccess, ProviderSource) {
    let mut app: Application = serde_json::from_value(json!({"provider":"devin"})).unwrap();
    app.resolve(Access::Desktop).unwrap();
    let tokens = exchange::tokens(
        &app,
        br#"{"token":"fixture-session"}"#,
        crate::unix_time_ms(),
        false,
    )
    .unwrap();
    let owner = ["private-user", "private-org"];
    let grant = StoredGrant::issue(&app, "slot", Some(&owner), tokens, None).unwrap();
    let raw = grant.encode().unwrap();
    let grant = StoredGrant::read(Provider::Devin, "slot", grant.expires_at_ms(), &raw).unwrap();
    let key = grant.token("slot", &app).unwrap();
    assert!(!raw.contains(&hex::encode(grant.capacity().as_bytes())));
    assert_eq!(
        partner::bearer(key),
        Some((Provider::Devin, "fixture-session"))
    );
    let route = grant.route().unwrap();
    (
        KeyAccess {
            connector: route.connector,
            grant_expires_at_ms: Some(grant.expires_at_ms()),
            extra_usage_disabled: true,
            reserve_basis_points: 0,
        },
        ProviderSource {
            id: "slot".into(),
            name: "fixture".into(),
            api_key: key.into(),
            base_url: route.base_url.into(),
            models: vec![],
            wire_api: WireApi::ChatCompletions,
            proxy_url: None,
        },
    )
}

#[tokio::test]
async fn protected_seat_reads_are_identical_on_both_hosts_and_preserve_blocks() {
    let (access, local) = source();
    let mut hosted = local.clone();
    hosted.base_url = Provider::Devin.hosted_endpoint().unwrap();
    let now = crate::unix_time_ms();
    let mut mixed = Message::default();
    mixed.number(14, 0);
    mixed.number(15, 52);
    mixed.number(17, now / 1000 + 300);
    let current = reply("private-user", Some("private-org"), "Pro", mixed);
    let mut partial = Message::default();
    partial.number(15, 33);
    let later = reply("private-user", Some("private-org"), "Pro", partial);
    let foreign = reply("other", Some("private-org"), "Pro", Message::default());
    let step = |status, mime, bytes| {
        (
            "server.codeium.com".into(),
            "POST /exa.seat_management_pb.SeatManagementService/GetUserStatus".into(),
            status,
            mime,
            bytes,
        )
    };
    let mime = "application/proto";
    let (client, peer) = auth_fixture::serve_bytes(
        vec![
            step(200, mime, current.clone()),
            step(200, mime, current.clone()),
            step(200, mime, later),
            step(200, mime, foreign),
            step(429, mime, vec![]),
            step(403, mime, vec![]),
            step(200, "application/json", current.clone()),
            step(206, mime, current),
        ],
        "",
    )
    .await;
    let scope = ManagementHttpScope::hosted(Arc::new(auth_fixture::Exchange(client.clone())));
    let read = async |src: &ProviderSource| {
        crate::read_subscription_stats(access, src, scope.clone())
            .await
            .read_value
            .unwrap()
    };
    let mut unbound = local.clone();
    unbound.api_key = format!("{PREFIX}cognition.devin_pkce:fixture-session");
    assert_eq!(
        read(&unbound).await.status,
        SourceStatsStatus::InvalidResponse
    );
    unbound.base_url = "https://example.test".into();
    assert!(
        crate::read_subscription_stats(access, &unbound, scope.clone())
            .await
            .read_value
            .is_err()
    );
    let stats = read(&local).await;
    let remote = crate::observed_hosted_balance_via(&client, &hosted, None)
        .await
        .unwrap();
    assert_eq!(stats, remote);
    assert_eq!(stats.provider, SourceStatsProvider::Devin);
    assert_eq!(stats.status, SourceStatsStatus::Available);
    assert_eq!(stats.balance_kind, SourceBalanceKind::Subscription);
    assert!(stats.amounts.is_empty() && stats.balance_micro_usd.is_none());
    assert!(!json!(stats).to_string().contains("private"));
    assert_eq!(json!(stats)["subscriptionPlan"], json!({"tier":"pro"}));
    assert_eq!(stats.quota_windows.len(), 2);
    assert_eq!(stats.quota_windows[1].remaining, 5200);
    let first = stats.observed(None, now);
    let reading = first
        .subscription_quota()
        .unwrap()
        .reading("m", now, 60_000, 0);
    assert!(reading.wait_until.is_some() && !reading.confirmed_empty);
    let second = read(&local).await.observed(Some(&first), now + 1);
    assert_eq!(second.quota_windows[0].remaining, 3300);
    assert_eq!(second.quota_windows[1].retained_at_ms, Some(now));
    for status in [
        SourceStatsStatus::InvalidResponse,
        SourceStatsStatus::RateLimited,
        SourceStatsStatus::Unauthorized,
        SourceStatsStatus::InvalidResponse,
        SourceStatsStatus::InvalidResponse,
    ] {
        let failed = read(&local).await.observed(Some(&second), now + 2);
        assert_eq!(failed.refresh_error, Some(status));
        assert_eq!(failed.as_of_ms, Some(now + 1));
        assert!(failed.stale);
        let quota = failed.subscription_quota().unwrap();
        assert_eq!(quota.windows, second.quota_windows[1..]);
    }
    let requests = peer.await.unwrap();
    assert_eq!(requests.len(), 8);
    let tag = hex::encode(capacity(&["private-user", "private-org"]).as_bytes());
    for request in requests {
        assert!(
            request
                .headers
                .contains("authorization: Basic fixture-session-fixture-session")
        );
        assert!(request.headers.contains("content-type: application/proto"));
        assert!(request.headers.contains("connect-protocol-version: 1"));
        assert_eq!(request.body, devin::metadata("fixture-session", "slot"));
        for text in [PREFIX, &tag, "private-"] {
            assert!(!request.headers.contains(text));
            assert!(!String::from_utf8_lossy(&request.body).contains(text));
        }
    }
}
