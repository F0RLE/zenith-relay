use super::*;

fn checked(proxy_id: &str, time: u64, ip: &str, timezone: Option<&str>) -> ProxyCheckResult {
    ProxyCheckResult {
        proxy_id: proxy_id.into(),
        checked_at_ms: time,
        elapsed_ms: 5,
        ip: Some(ip.parse().unwrap()),
        country_code: Some("NL".into()),
        timezone: timezone.map(str::to_owned),
        error_code: None,
        ..ProxyCheckResult::default()
    }
}

#[test]
fn only_accepted_checks_enter_the_bounded_outcome_history() {
    use super::super::check::CheckOutcome;
    let mut pool = ProxyPool::default();
    let url = "http://proxy.example:8080/";
    pool.import(&[url.into()], 1).unwrap();
    let id = pool.id_for_url(url).unwrap();
    for time in 1..=26 {
        let mut check = checked(&id, time, "203.0.113.9", None);
        if time == 25 {
            check.error_code = Some("proxy_check_timeout".into());
        }
        assert!(pool.record_check(url, check.clone()));
        assert!(!pool.record_check(url, check));
    }
    let restored = ProxyPool::from_json(&serde_json::to_string(&pool).unwrap()).unwrap();
    let history = &restored.entries[0]
        .last_check
        .as_ref()
        .unwrap()
        .recent_checks;
    assert_eq!(history.len(), 24);
    assert_eq!(
        history[22..],
        [CheckOutcome::Timeout, CheckOutcome::Success]
    );
}

#[test]
fn proxy_summary_redacts_ipv6_route_without_changing_the_saved_url() {
    let mut pool = ProxyPool::default();
    let url = "http://login-country-us:secret@[2001:db8::1]:8080/";
    pool.import(&[url.into()], 1).unwrap();
    let summary = pool.summary();
    let entry = &summary.entries[0];
    assert_eq!(entry.endpoint, "http://[2001:db8::1]:8080");
    assert_eq!(entry.country_code.as_deref(), Some("US"));
    assert_eq!(pool.stored_url(&entry.id).unwrap(), url);
}

#[test]
fn proxy_hint_uses_the_checked_country_of_the_exact_route() {
    let mut pool = ProxyPool::default();
    let url = "http://login-country-us:secret@proxy.example.test:8123/";
    pool.import(&[url.into()], 1).unwrap();
    let id = pool.id_for_url(url).unwrap();
    assert_eq!(pool.checked_country_for_url(url), None);

    let mut observed = checked(&id, 2, "203.0.113.9", None);
    observed.location_source = Some("cloudflare".into());
    assert!(pool.record_check(url, observed.clone()));
    assert_eq!(pool.checked_country_for_url(url).as_deref(), Some("NL"));
    assert_eq!(
        pool.checked_country_for_url(&url.replace("secret", "other")),
        None
    );

    observed.checked_at_ms = 3;
    observed.location_error_code = Some("proxy_location_mismatch".into());
    assert!(pool.record_check(url, observed));
    assert_eq!(pool.checked_country_for_url(url), None);
}

#[test]
fn conflicting_dual_stack_geography_clears_the_previous_zone_for_the_same_exit() {
    let mut pool = ProxyPool::default();
    pool.import(&["http://proxy.example:8080".into()], 1)
        .unwrap();
    let id = pool.summary().entries[0].id.clone();
    let url = pool.stored_url(&id).unwrap();
    pool.record_check(
        &url,
        checked(&id, 10, "203.0.113.9", Some("Europe/Amsterdam")),
    );
    let mut conflict = checked(&id, 20, "203.0.113.9", None);
    conflict.location_error_code = Some("proxy_location_conflict".into());
    assert!(pool.record_check(&url, conflict));
    assert_eq!(pool.timezone_observation(&id).unwrap(), None);
}

#[test]
fn checks_persist_valid_zones_and_reject_stale_deleted_or_replaced_proxies() {
    let mut pool = ProxyPool::default();
    pool.import(&["http://proxy.example:8080".into()], 1)
        .unwrap();
    let id = pool.summary().entries[0].id.clone();
    let url = pool.stored_url(&id).unwrap();
    assert!(pool.record_check(
        &url,
        checked(&id, 10, "203.0.113.9", Some(" Europe/Amsterdam "))
    ));
    assert_eq!(
        pool.timezone_observation(&id)
            .unwrap()
            .as_ref()
            .map(|evidence| evidence.timezone.as_str()),
        Some("Europe/Amsterdam")
    );
    assert!(!pool.record_check(&url, checked(&id, 9, "203.0.113.9", Some("Asia/Tokyo"))));
    let restored = ProxyPool::from_json(&serde_json::to_string(&pool).unwrap()).unwrap();
    assert_eq!(restored.summary(), pool.summary());
    pool.entries[0].url = "http://replacement.example:8080/".into();
    assert!(!pool.record_check(&url, checked(&id, 20, "203.0.113.9", Some("Asia/Tokyo"))));
    pool.entries.clear();
    assert!(!pool.record_check(&url, checked(&id, 30, "203.0.113.9", Some("Asia/Tokyo"))));
}

#[test]
fn failed_checks_keep_a_known_zone_but_a_changed_exit_without_a_zone_invalidates_it() {
    let mut pool = ProxyPool::default();
    pool.import(&["http://proxy.example:8080".into()], 1)
        .unwrap();
    let id = pool.summary().entries[0].id.clone();
    let url = pool.stored_url(&id).unwrap();
    pool.record_check(
        &url,
        checked(&id, 10, "203.0.113.9", Some("Europe/Amsterdam")),
    );
    pool.record_check(
        &url,
        checked(&id, 20, "203.0.113.9", Some("Invalid/Timezone")),
    );
    assert_eq!(
        pool.timezone_observation(&id)
            .unwrap()
            .as_ref()
            .map(|evidence| evidence.timezone.as_str()),
        Some("Europe/Amsterdam")
    );
    assert_eq!(
        pool.summary().entries[0]
            .last_check
            .as_ref()
            .unwrap()
            .timezone,
        None
    );
    let mut failed = checked(&id, 30, "203.0.113.10", Some("Asia/Tokyo"));
    failed.error_code = Some("proxy_check_timeout".into());
    failed.ip = None;
    pool.record_check(&url, failed);
    assert_eq!(
        pool.timezone_observation(&id)
            .unwrap()
            .as_ref()
            .map(|evidence| evidence.timezone.as_str()),
        Some("Europe/Amsterdam")
    );
    pool.record_check(&url, checked(&id, 40, "203.0.113.10", None));
    assert_eq!(pool.timezone_observation(&id).unwrap(), None);
}

#[test]
fn failed_geolocation_does_not_extend_timezone_evidence_and_legacy_preferences_are_not_evidence() {
    let mut pool = ProxyPool::default();
    pool.import(&["http://proxy.example:8080".into()], 1)
        .unwrap();
    let id = pool.summary().entries[0].id.clone();
    let url = pool.stored_url(&id).unwrap();
    pool.record_check(
        &url,
        checked(&id, 10, "203.0.113.9", Some("Europe/Amsterdam")),
    );
    let mut unavailable = checked(&id, 20, "203.0.113.9", None);
    unavailable.location_source = Some("cloudflare".into());
    unavailable.location_error_code = Some("proxy_location_unavailable".into());
    pool.record_check(&url, unavailable);
    let evidence = pool.timezone_observation(&id).unwrap().unwrap();
    assert_eq!(evidence.observed_at_ms, 10);
    let expires = 10 + zenith_relay_core::request_timezone::PROXY_TIMEZONE_MAX_AGE_MS;
    for (now, expected) in [
        (9, None),
        (expires - 1, Some("Europe/Amsterdam")),
        (expires, None),
    ] {
        assert_eq!(evidence.current(now), expected);
        let summary = pool.summary_at(now);
        assert_eq!(summary.entries[0].timezone.as_deref(), expected);
        assert_eq!(
            summary.entries[0].timezone_expires_at_ms,
            expected.map(|_| expires)
        );
    }
    let mut serialized = serde_json::to_value(&pool).unwrap();
    serialized["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("timezoneObservedAtMs");
    serialized["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("lastCheck");
    let restored = ProxyPool::from_json(&serialized.to_string()).unwrap();
    assert_eq!(restored.timezone_observation(&id).unwrap(), None);
}
