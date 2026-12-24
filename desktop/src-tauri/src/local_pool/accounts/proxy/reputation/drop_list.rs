use super::{
    Client, Evidence, INVALID, IpAddr, LookupResult, Path, UNAVAILABLE, Value, fetch, label,
};
use crate::files::{atomic_write_bytes, read_optional_regular_file_bounded};
use ipnet::IpNet;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;

const MAX: usize = 2 * 1024 * 1024;
const DAY: Duration = Duration::from_secs(86_400);
const RETRY_DELAY: Duration = Duration::from_secs(3600);
static IPV4: Mutex<Option<Instant>> = Mutex::const_new(None);
static IPV6: Mutex<Option<Instant>> = Mutex::const_new(None);

// Download the public family list, never send an IP as a query. Preserve its
// original attribution and date. A missing footer is not a negative result.
pub(super) async fn lookup(client: &Client, cache: &Path, ip: IpAddr) -> LookupResult<Evidence> {
    let (name, gate) = if ip.is_ipv4() {
        ("drop_v4.json", &IPV4)
    } else {
        ("drop_v6.json", &IPV6)
    };
    let mut last_attempt = gate.lock().await;
    let path = cache.join(name);
    if let Ok(modified) = path.metadata().and_then(|m| m.modified())
        && SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age < DAY)
        && let Some(bytes) =
            read_optional_regular_file_bounded(&path, MAX as u64).map_err(|_| UNAVAILABLE)?
    {
        return parse(&bytes, ip);
    }
    // Bound failed or timed-out refreshes too, even when many cards share a list.
    if last_attempt.is_some_and(|at| at.elapsed() < RETRY_DELAY) {
        return Err("limited");
    }
    *last_attempt = Some(Instant::now());
    let request = client.get(format!("https://www.spamhaus.org/drop/{name}"));
    let bytes = fetch(client, request, MAX).await?;
    let evidence = parse(&bytes, ip)?;
    atomic_write_bytes(&path, &bytes).map_err(|_| UNAVAILABLE)?;
    Ok(evidence)
}

fn parse(bytes: &[u8], ip: IpAddr) -> LookupResult<Evidence> {
    let mut cidr = None;
    let mut count = 0;
    let mut lines = std::str::from_utf8(bytes)
        .map_err(|_| INVALID)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .peekable();
    while let Some(line) = lines.next() {
        let row: Value = serde_json::from_str(line).map_err(|_| INVALID)?;
        if lines.peek().is_none() && count > 0 {
            return Ok(Evidence::Range {
                cidr,
                published_at_ms: row["timestamp"]
                    .as_u64()
                    .and_then(|t| t.checked_mul(1000))
                    .filter(|t| *t > 0 && *t <= 8_640_000_000_000_000)
                    .ok_or(INVALID)?,
                copyright: label(&row["copyright"]).ok_or(INVALID)?,
            });
        }
        let net: IpNet = row["cidr"]
            .as_str()
            .ok_or(INVALID)?
            .parse()
            .map_err(|_| INVALID)?;
        if net.addr().is_ipv4() != ip.is_ipv4() || net.prefix_len() == 0 {
            return Err(INVALID);
        }
        if net.contains(&ip) {
            cidr = Some(net.to_string());
        }
        count += 1;
    }
    Err(INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_complete_matching_family_and_copyright() {
        for (range, address, other) in [
            ("203.0.113.0/24", "203.0.113.9", "192.0.2.2"),
            ("2001:db8::/48", "2001:db8::9", "2001:db8:1::1"),
        ] {
            let ip = address.parse().unwrap();
            let rows = format!("{{\"cidr\":\"{range}\"}}\n");
            assert!(parse(rows.as_bytes(), ip).is_err());
            let list = rows + "{\"timestamp\":1670000000,\"copyright\":\"The Spamhaus Project\"}\n";
            assert!(matches!(
                parse(list.as_bytes(), ip).unwrap(),
                Evidence::Range { cidr: Some(_), .. }
            ));
            assert!(matches!(
                parse(list.as_bytes(), other.parse().unwrap()).unwrap(),
                Evidence::Range { cidr: None, .. }
            ));
            assert!(parse(&[b"bad\n".as_slice(), list.as_bytes()].concat(), ip).is_err());
        }
    }

    #[tokio::test]
    async fn retry_delay_does_not_block_lookup_in_the_local_copy() {
        let cache = tempfile::tempdir().unwrap();
        let client = Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:0").unwrap())
            .build()
            .unwrap();
        let ip = "203.0.113.9".parse().unwrap();
        *IPV4.lock().await = Some(Instant::now());
        assert!(matches!(
            lookup(&client, cache.path(), ip).await,
            Err("limited")
        ));
        let list = b"{\"cidr\":\"203.0.113.0/24\"}\n{\"timestamp\":1670000000,\"copyright\":\"The Spamhaus Project\"}\n";
        atomic_write_bytes(&cache.path().join("drop_v4.json"), list).unwrap();
        assert!(matches!(
            lookup(&client, cache.path(), ip).await.unwrap(),
            Evidence::Range { cidr: Some(_), .. }
        ));
        *IPV4.lock().await = None;
    }
}
