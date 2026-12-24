use super::{ErrorCode, LocalPoolError};
use percent_encoding::percent_decode_str;
use reqwest::{Client, redirect::Policy};
use std::{net::IpAddr, time::Duration};
use url::Url;
use zenith_relay_core::{accounts::normalize_login_email, collect_limited};
use zeroize::Zeroizing;

mod message;

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BYTES: usize = 64 * 1024;

pub(super) async fn preview(email: &str, link: &str) -> Result<Option<String>, LocalPoolError> {
    let url = mailbox_url(email, link)
        .ok_or_else(|| LocalPoolError::invalid_state("invalid mailbox link"))?;
    let body = tokio::time::timeout(TIMEOUT, read(url))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| {
            LocalPoolError::new(ErrorCode::GatewayUnavailable, "email code is unavailable")
        })?;
    Ok(message::parse(&body, email.trim()))
}

// Only use the URL the user pasted. Never append the account address, credentials
// or browser session, and never retry a different service on an invalid response.
fn mailbox_url(email: &str, link: &str) -> Option<Url> {
    let email = normalize_login_email(email)?;
    let link = link.trim();
    let authority = link.strip_prefix("https://")?.split(['/', '?']).next()?;
    if link.len() > 2048
        || authority.is_empty()
        || authority.contains('@')
        || link.contains(['\\', '#'])
        || link.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let mut url = Url::parse(link).ok()?;
    let host = url.domain()?;
    let (_, suffix) = host.rsplit_once('.')?;
    if !suffix.as_bytes().first()?.is_ascii_alphabetic()
        || matches!(suffix, "localhost" | "local")
        || host.split('.').any(|label| {
            label.is_empty()
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || url.port().is_some()
    {
        return None;
    }

    let mut found = false;
    let mut check = |value: &str| -> Option<bool> {
        let decoded = percent_decode_str(value).decode_utf8().ok()?;
        if !decoded.contains('@') {
            return Some(false);
        }
        if found || decoded != email {
            return None;
        }
        found = true;
        Some(true)
    };
    for segment in url.path_segments()? {
        check(segment)?;
    }
    if let Some(query) = url.query() {
        // Preserve the other query parameters byte-for-byte.
        let mut encoded = String::with_capacity(query.len());
        for (index, pair) in query.split('&').enumerate() {
            if index != 0 {
                encoded.push('&');
            }
            if let Some((key, value)) = pair.split_once('=')
                && check(value)?
                && value.contains('+')
            {
                // In a pasted plus-address '+' is literal, not a form space.
                encoded.push_str(key);
                encoded.push('=');
                encoded.push_str(&value.replace('+', "%2B"));
            } else {
                encoded.push_str(pair);
            }
        }
        if encoded != query {
            url.set_query(Some(&encoded));
        }
    }
    found.then_some(url)
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                | [168, 63, 129, 16]
        ),
        // Global unicast only; exclude special-use, documentation and 6to4 ranges.
        IpAddr::V6(ip) => {
            let [first, second, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x01ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0x0fff)
                )
        }
    }
}

async fn read(url: Url) -> Option<Zeroizing<String>> {
    let host = url.domain()?;
    let peers: Vec<_> = tokio::net::lookup_host((host, 443)).await.ok()?.collect();
    if peers.is_empty() || peers.iter().any(|addr| !public_address(addr.ip())) {
        return None;
    }
    // Pin the checked resolution, including on a retry. Keep TLS on the original host.
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .resolve_to_addrs(host, &peers)
        .build()
        .ok()?;
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = collect_limited(response, MAX_BYTES).await.ok()?;
    Some(Zeroizing::new(String::from_utf8(bytes).ok()?))
}

#[cfg(test)]
mod tests;
