use serde::{Deserialize, Serialize};

/// Positions in one Zenith bundle, not local account IDs or authorization evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BundleRouteGroup {
    pub members: Vec<usize>,
    pub selected: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BundleRouteHint {
    pub group: usize,
    pub selected: bool,
}

pub(super) fn route_bindings(
    groups: &[BundleRouteGroup],
    len: usize,
) -> Option<Vec<Option<BundleRouteHint>>> {
    let mut routes = vec![None; len];
    for group in groups {
        if !(2..=super::routes::MAX_ROUTE_CONNECTIONS).contains(&group.members.len())
            || !group.members.contains(&group.selected)
        {
            return None;
        }
        for &member in &group.members {
            let route = routes.get_mut(member)?;
            if route.is_some() {
                return None;
            }
            *route = Some(BundleRouteHint {
                group: group.members[0],
                selected: member == group.selected,
            });
        }
    }
    Some(routes)
}
