use super::*;
use crate::local_pool::accounts::proxy::check::ProxyCheckResult;
use serde_json::json;

fn input(source: Source) -> Lookup {
    Lookup {
        source,
        proxy_id: "synthetic".into(),
        ip: "203.0.113.9".parse().unwrap(),
        api_key: Some("fixture-key".into()),
    }
}

#[test]
fn requires_current_successful_observation_of_exact_address_and_proxy() {
    let mut pool = ProxyPool::default();
    let url = "http://proxy.example:8010/";
    pool.import(&[url.into()], 1).unwrap();
    let mut lookup = input(Source::Spamhaus);
    lookup.proxy_id = pool.id_for_url(url).unwrap();
    assert!(lookup.validate(&pool, 12).is_err());
    let mut check = ProxyCheckResult {
        proxy_id: lookup.proxy_id.clone(),
        checked_at_ms: 10,
        ip: Some(lookup.ip),
        ipv6: Some("2001:db8::9".parse().unwrap()),
        ..Default::default()
    };
    assert!(pool.record_check(url, check.clone()));
    assert!(lookup.validate(&pool, 12).is_ok());
    assert!(lookup.validate(&pool, 1_000_000).is_err());
    lookup.ip = "192.0.2.17".parse().unwrap();
    assert!(lookup.validate(&pool, 12).is_err());
    lookup.ip = "2001:db8::9".parse().unwrap();
    assert!(lookup.validate(&pool, 12).is_ok());
    check.checked_at_ms = 15;
    check.error_code = Some("proxy_check_timeout".into());
    assert!(pool.record_check(url, check));
    assert!(lookup.validate(&pool, 16).is_err());
}

#[test]
fn keyed_sources_never_mix_headers_or_leak_raw_responses() {
    let client = Client::builder().no_proxy().build().unwrap();
    let mut lookup = input(Source::AbuseIpdb);
    let request = lookup.keyed_request(&client).unwrap().build().unwrap();
    assert_eq!(request.url().host_str(), Some("api.abuseipdb.com"));
    assert!(!request.url().as_str().contains("fixture-key"));
    assert!(request.headers()["key"].is_sensitive());
    assert!(!request.headers().contains_key("x-api-key"));
    let data = json!({"data": {"ipAddress":"203.0.113.9","totalReports":2,"numDistinctUsers":1,
        "usageType":"Mobile ISP", "lastReportedAt":"2026-10-01T12:00:00Z",
        "reports":[{"comment":"never-forward-this"}]}});
    let evidence = serde_json::to_value(lookup.parse(&data).unwrap()).unwrap();
    assert_eq!(evidence["reports"], 2);
    assert!(evidence["lastReportMs"].is_number());
    assert!(!evidence.to_string().contains("never-forward-this"));
    assert!(
        lookup
            .parse(&json!({"data":{"ipAddress":"203.0.113.9"}}))
            .is_err()
    );
    lookup.source = Source::CrowdSec;
    let request = lookup.keyed_request(&client).unwrap().build().unwrap();
    assert_eq!(request.url().host_str(), Some("cti.api.crowdsec.net"));
    assert!(request.headers()["x-api-key"].is_sensitive());
    assert!(!request.headers().contains_key("key"));
    let value = json!({"ip":"203.0.113.9","reputation":"suspicious",
        "behaviors":[{"label":"Example"}], "history": {"first_seen":"2026-01-01T00:00:00Z"}});
    let report = serde_json::to_value(lookup.parse(&value).unwrap()).unwrap();
    assert_eq!(report["behaviors"], json!(["Example"]));
    assert!(report["firstSeenMs"].is_number());
    lookup.ip = "203.0.113.10".parse().unwrap();
    assert!(lookup.parse(&value).is_err());
    lookup.api_key = Some("bad\nkey".into());
    assert!(lookup.keyed_request(&client).is_err());
}
