use crate::server_origin;
use reqwest::Certificate;
use std::sync::OnceLock;
use url::{Host, Url};

const INVALID: &str = "invalid_hosted_loopback_ca";
const MAX_PEM_BYTES: usize = 16 * 1024;

struct LoopbackCa {
    origin: String,
    certificate: Certificate,
}

static TRUST: OnceLock<LoopbackCa> = OnceLock::new();

fn validate_origin(value: &str) -> Result<String, &'static str> {
    let origin = server_origin(value).map_err(|_| INVALID)?;
    let url = Url::parse(&origin).map_err(|_| INVALID)?;
    let loopback = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !loopback || url.scheme() != "https" {
        return Err(INVALID);
    }
    Ok(origin)
}

/// Opt in once from the native application's local configuration, not from an invitation.
pub fn configure_loopback_ca(origin: &str, pem: &[u8]) -> Result<(), &'static str> {
    let origin = validate_origin(origin)?;
    if pem.len() > MAX_PEM_BYTES {
        return Err(INVALID);
    }
    let mut certificates = Certificate::from_pem_bundle(pem).map_err(|_| INVALID)?;
    if certificates.len() != 1 {
        return Err(INVALID);
    }
    let certificate = certificates.pop().ok_or(INVALID)?;
    TRUST
        .set(LoopbackCa {
            origin,
            certificate,
        })
        .map_err(|_| INVALID)
}

fn matches_origin(origin: &str, url: &Url) -> bool {
    url.origin().ascii_serialization() == origin
}

pub(super) fn certificate_for(url: &Url) -> Option<Certificate> {
    TRUST
        .get()
        .filter(|trust| matches_origin(&trust.origin, url))
        .map(|trust| trust.certificate.clone())
}

pub fn trusted_local_origin(url: &Url) -> bool {
    url.scheme() == "https" && url.domain() == Some("localhost") && certificate_for(url).is_some()
}

pub fn trusted_local_client(
    url: &Url,
    timeout: std::time::Duration,
) -> Result<reqwest::Client, &'static str> {
    if !trusted_local_origin(url) {
        return Err(INVALID);
    }
    crate::request::client_for(url, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_trust_is_https_and_origin_bound() {
        let origin = validate_origin("https://localhost:14742/").unwrap();
        assert_eq!(origin, "https://localhost:14742");
        let matches = |address| matches_origin(&origin, &Url::parse(address).unwrap());
        assert!(matches(
            "https://localhost:14742/api/hosted/v1/public/config"
        ));
        for address in [
            "https://localhost:14743",
            "http://localhost:14742",
            "https://localhost.example:14742",
            "https://127.0.0.1:14742",
        ] {
            assert!(!matches(address), "{address}");
        }
        for address in [
            "https://example.test:14742",
            "https://192.168.1.4:14742",
            "http://localhost:14742",
            "https://localhost:14742/admin",
            "https://user@localhost:14742",
        ] {
            assert_eq!(validate_origin(address), Err(INVALID), "{address}");
        }
    }

    #[test]
    fn malformed_or_oversized_local_certificates_are_rejected() {
        const ORIGIN: &str = "https://localhost:14742";
        assert_eq!(
            configure_loopback_ca(ORIGIN, b"not a certificate"),
            Err(INVALID)
        );
        assert_eq!(
            configure_loopback_ca(ORIGIN, &vec![b'x'; MAX_PEM_BYTES + 1]),
            Err(INVALID)
        );
    }
}
