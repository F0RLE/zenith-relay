use super::*;
use crate::providers::keys::{KEY_ENDPOINTS, KeyConnector};
use std::collections::{BTreeMap, BTreeSet};

const GUIDE: &str = include_str!("../../../../../docs/architecture/CONNECTION_METHODS.md");

// Check the published inventory against the typed registry, not a snapshot of
// one operator's enabled applications. Adding a method requires a reviewed row.
pub(in crate::providers) fn check_table(heading: &str, mut expected: Vec<String>) {
    let mut rows: Vec<_> = GUIDE
        .split_once(heading)
        .unwrap()
        .1
        .split("\n## ")
        .next()
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    rows.sort_unstable();
    expected.sort_unstable();
    assert_eq!(rows, expected, "{heading}");
}

#[test]
fn sign_in_inventory_tracks_registered_flows_and_private_client_boundaries() {
    let rows = CONNECTORS
        .0
        .iter()
        .map(|entry| {
            let descriptor = &entry.descriptor;
            let target = match entry.target {
                Target::Account(_) => "Account",
                Target::Personal => "Personal",
                Target::Source(KeyConnector::Partner(_)) => "Partner source",
                Target::Source(_) => "Metered source",
            };
            let flows = std::iter::once(descriptor.sign_in_flow)
                .chain(descriptor.alternate_flows.iter().copied())
                .map(|flow| match flow {
                    AccountSignInFlow::AuthorizationCodePkce => "PKCE",
                    AccountSignInFlow::DynamicClientPkce => "Dynamic PKCE",
                    AccountSignInFlow::HeadlessPkce => "Headless PKCE",
                    AccountSignInFlow::DeviceAuthorization => "Device",
                    AccountSignInFlow::ServiceAccount => "Service account",
                })
                .collect::<Vec<_>>()
                .join(", ");
            let private = if descriptor.supports_private_sign_in() {
                "Yes"
            } else {
                "No"
            };
            format!("| `{}` | {target} | {flows} | {private} |", descriptor.id)
        })
        .collect();
    check_table("## Sign-in registry", rows);
}

#[test]
fn static_key_inventory_separates_billing_and_native_wires() {
    let mut wires = BTreeMap::<_, BTreeSet<crate::WireApi>>::new();
    for endpoint in KEY_ENDPOINTS {
        let name = serde_json::json!(endpoint.connector);
        let key = (name.as_str().unwrap().to_owned(), endpoint.subscription);
        wires.entry(key).or_default().extend(endpoint.upstream);
    }
    let rows = wires
        .into_iter()
        .map(|((connector, subscription), routes)| {
            let billing = if subscription { "Plan" } else { "Metered" };
            let names = routes
                .iter()
                .map(|wire| wire.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("| `{connector}` | {billing} | {names} |")
        })
        .collect();
    check_table("## Named static keys", rows);
}
