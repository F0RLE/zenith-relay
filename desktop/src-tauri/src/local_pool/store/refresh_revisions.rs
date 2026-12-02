use std::collections::{BTreeMap, BTreeSet};

pub(super) fn valid_revision_index<'a>(
    clock: u64,
    revisions: &BTreeMap<String, u64>,
    mut ids: impl Iterator<Item = &'a str>,
) -> bool {
    let mut seen = BTreeSet::new();
    ids.all(|id| {
        seen.insert(id)
            && revisions
                .get(id)
                .is_some_and(|revision| *revision > 0 && *revision <= clock)
    }) && seen.len() == revisions.len()
}

pub(super) fn advance_revision(clock: &mut u64) -> Option<u64> {
    *clock = clock.checked_add(1)?;
    Some(*clock)
}

pub(super) fn reconcile_revisions<T>(
    mut clock: u64,
    saved: &BTreeMap<String, u64>,
    previous: &[T],
    current: &[T],
    id_of: impl Fn(&T) -> &str,
    same_scope: impl Fn(&T, &T) -> bool,
) -> Option<(u64, BTreeMap<String, u64>)> {
    let previous_by_id = previous
        .iter()
        .map(|record| (id_of(record), record))
        .collect::<BTreeMap<_, _>>();
    let mut revisions = BTreeMap::new();
    for record in current {
        let id = id_of(record);
        let revision = if previous_by_id
            .get(id)
            .is_some_and(|previous| same_scope(previous, record))
        {
            *saved.get(id)?
        } else {
            advance_revision(&mut clock)?
        };
        if revisions.insert(id.to_owned(), revision).is_some() {
            return None;
        }
    }
    Some((clock, revisions))
}
