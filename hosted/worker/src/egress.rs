//! The node can carry encrypted bytes for a fixed HTTPS peer. It cannot
//! resolve names, choose a port or inspect the installation's supplier TLS.
use std::{collections::BTreeSet, io, net::Ipv4Addr};

#[derive(Default, Clone)]
pub struct Targets(BTreeSet<Ipv4Addr>);

impl Targets {
    pub fn parse(data: &str) -> io::Result<Self> {
        let mut allowed = BTreeSet::new();
        for line in data.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let ip = line.parse().map_err(|_| io::ErrorKind::InvalidInput)?;
            if !public_ipv4(ip) || !allowed.insert(ip) || allowed.len() > 128 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        Ok(Self(allowed))
    }

    pub(super) fn addresses(&self) -> Vec<Ipv4Addr> {
        self.0.iter().copied().collect()
    }

    pub(super) fn approved(&self, authority: &str) -> Option<Ipv4Addr> {
        let ip = authority.strip_suffix(":443")?.parse().ok()?;
        self.0.contains(&ip).then_some(ip)
    }
}

pub fn public_ipv4(ip: Ipv4Addr) -> bool {
    // Exclude special-use networks, including globally reachable exceptions
    // inside them. Azure's platform virtual address is not a provider route.
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 31, 196, _]
            | [192, 52, 193, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [192, 175, 48, _]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
            | [168, 63, 129, 16]
    )
}

#[test]
fn only_an_explicit_numeric_https_peer_is_eligible() {
    let allow = Targets::parse("1.1.1.1\n").unwrap();
    assert!(allow.approved("1.1.1.1:443").is_some());
    for other in ["1.0.0.1:443", "1.1.1.1:80", "host:443", "1.1.1.1:443/"] {
        assert_eq!(allow.approved(other), None);
    }
    for invalid in ["127.0.0.1", "169.254.169.254", "::1", "10.0.0.1", "x"] {
        assert!(Targets::parse(invalid).is_err());
    }
}
