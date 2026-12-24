use super::super::order::normalize;
use std::collections::BTreeMap;

/// Only a decimal spelling of the same fully scoped release can supplement
/// an exact miss. None marks a collision; there is no weaker leaf lookup.
pub(super) struct RecordIndex<'a, T> {
    exact: &'a BTreeMap<String, T>,
    versions: BTreeMap<String, Option<&'a T>>,
}

impl<'a, T> RecordIndex<'a, T> {
    pub(super) fn new(records: &'a BTreeMap<String, T>) -> Self {
        let mut index = Self {
            exact: records,
            versions: BTreeMap::new(),
        };
        for (model_id, metadata_record) in records {
            index
                .versions
                .entry(version_match_id(model_id))
                .and_modify(|candidate| *candidate = None)
                .or_insert(Some(metadata_record));
        }
        index
    }

    pub(super) fn get(&self, model_id: &str) -> Option<&'a T> {
        let key = normalize(model_id);
        if let Some(metadata_record) = self.exact.get(&key) {
            return Some(metadata_record);
        }
        *self.versions.get(&version_match_id(&key))?
    }
}

// Normalize only decimal release separators; provider boundaries and other
// punctuation remain significant. Variant suffixes are compared separately.
fn version_match_id(model_id: &str) -> String {
    let start = model_id.rfind('/').map_or(0, |i| i + 1);
    let end = model_id[start..]
        .find(':')
        .map_or(model_id.len(), |i| start + i);
    let bytes = model_id.as_bytes();
    model_id
        .char_indices()
        .map(|(index, character)| {
            if character == '.'
                && index > start
                && index + 1 < end
                && bytes[index - 1].is_ascii_digit()
                && bytes[index + 1].is_ascii_digit()
            {
                '-'
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
