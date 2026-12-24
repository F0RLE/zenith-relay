use super::{MetadataFieldProvenance, normalized_fields};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeMap};
use std::{
    borrow::Borrow,
    collections::BTreeMap,
    ops::Index,
    sync::{Arc, LazyLock},
};

type Origin = Arc<MetadataFieldProvenance>;
type Expanded = BTreeMap<String, Origin>;

/// Per-field origins, serialized as a map in lexical field order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldProvenance(Fields);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Fields {
    Compact(Vec<OriginFields>),
    // Preserve fields from serialized catalogs that this version does not know.
    Extended(Expanded),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OriginFields {
    mask: u128,
    origin: Origin,
}

// Use the merge's field names, but keep their original path order there.
static FIELD_NAMES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut fields: Vec<_> = normalized_fields().map(|(name, _)| name).collect();
    fields.sort_unstable();
    assert!(fields.len() <= u128::BITS as usize);
    assert!(fields.windows(2).all(|pair| pair[0] != pair[1]));
    fields
});

fn field_mask(field: &str) -> Option<u128> {
    let index = FIELD_NAMES.binary_search(&field).ok()?;
    Some(1 << index)
}

fn compact_origin(groups: &[OriginFields], mask: u128) -> Option<&Origin> {
    groups
        .iter()
        .find(|group| group.mask & mask != 0)
        .map(|group| &group.origin)
}

impl Default for FieldProvenance {
    fn default() -> Self {
        Self(Fields::Compact(Vec::new()))
    }
}

impl FieldProvenance {
    pub fn get(&self, field: &str) -> Option<&Origin> {
        match &self.0 {
            Fields::Compact(groups) => compact_origin(groups, field_mask(field)?),
            Fields::Extended(fields) => fields.get(field),
        }
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Fields::Compact(groups) => groups
                .iter()
                .map(|group| group.mask.count_ones() as usize)
                .sum(),
            Fields::Extended(fields) => fields.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match &self.0 {
            Fields::Compact(groups) => groups.is_empty(),
            Fields::Extended(fields) => fields.is_empty(),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Origin)> {
        let (groups, expanded) = self.storage();
        let mut fields = groups.iter().fold(0, |mask, group| mask | group.mask);
        std::iter::from_fn(move || {
            if fields == 0 {
                return None;
            }
            let index = fields.trailing_zeros() as usize;
            fields &= fields - 1;
            compact_origin(groups, 1 << index).map(|origin| (FIELD_NAMES[index], origin))
        })
        .chain(
            expanded
                .into_iter()
                .flatten()
                .map(|(field, origin)| (field.as_str(), origin)),
        )
    }

    pub fn values(&self) -> impl Iterator<Item = &Origin> {
        self.iter().map(|(_, origin)| origin)
    }

    pub(in crate::model_metadata) fn insert(
        &mut self,
        field: &str,
        origin: impl Borrow<MetadataFieldProvenance> + Into<Origin>,
    ) {
        let groups = match &mut self.0 {
            Fields::Compact(groups) => groups,
            Fields::Extended(fields) => {
                fields.insert(field.into(), origin.into());
                return;
            }
        };
        let mask = field_mask(field).expect("known catalog field");
        if let Some(index) = groups.iter().position(|group| group.mask & mask != 0) {
            let group = &mut groups[index];
            if group.origin.as_ref() == origin.borrow() {
                return;
            }
            group.mask &= !mask;
            if group.mask == 0 {
                groups.swap_remove(index);
            }
        }
        if let Some(group) = groups
            .iter_mut()
            .find(|group| group.origin.as_ref() == origin.borrow())
        {
            group.mask |= mask;
        } else {
            groups.push(OriginFields {
                mask,
                origin: origin.into(),
            });
        }
        groups.sort_unstable_by_key(|group| group.mask.trailing_zeros());
    }

    pub(in crate::model_metadata) fn shrink_to_fit(&mut self) {
        if let Fields::Compact(groups) = &mut self.0 {
            groups.shrink_to_fit();
        }
    }

    pub(in crate::model_metadata) fn slots_bytes(&self) -> usize {
        match &self.0 {
            Fields::Compact(groups) => groups.capacity() * size_of::<OriginFields>(),
            Fields::Extended(fields) => {
                fields.len() * size_of::<(String, Origin)>()
                    + fields.keys().map(String::capacity).sum::<usize>()
            }
        }
    }

    pub(in crate::model_metadata) fn origin_groups(&self) -> impl Iterator<Item = &Origin> {
        let (groups, expanded) = self.storage();
        groups
            .iter()
            .map(|group| &group.origin)
            .chain(expanded.into_iter().flat_map(BTreeMap::values))
    }

    fn storage(&self) -> (&[OriginFields], Option<&Expanded>) {
        match &self.0 {
            Fields::Compact(groups) => (groups, None),
            Fields::Extended(fields) => (&[], Some(fields)),
        }
    }
}

impl Index<&str> for FieldProvenance {
    type Output = Origin;

    fn index(&self, field: &str) -> &Self::Output {
        self.get(field).expect("field has no catalog provenance")
    }
}

impl Serialize for FieldProvenance {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.len()))?;
        for (field, origin) in self.iter() {
            map.serialize_entry(field, origin)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for FieldProvenance {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let expanded = Expanded::deserialize(deserializer)?;
        if expanded.keys().any(|field| field_mask(field).is_none()) {
            return Ok(Self(Fields::Extended(expanded)));
        }
        let mut compact = Self::default();
        for (field, origin) in expanded {
            compact.insert(&field, origin);
        }
        compact.shrink_to_fit();
        Ok(compact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_share_origins_and_replacement_preserves_field_order() {
        let primary = Arc::new(MetadataFieldProvenance {
            source: "models_dev".into(),
            source_model_id: Some("vendor/model".into()),
            ..Default::default()
        });
        let fallback = Arc::new(MetadataFieldProvenance {
            source: "relay_protocol_policy".into(),
            revision: Some("policy-revision".into()),
            ..Default::default()
        });
        let mut fields = FieldProvenance::default();
        assert!(fields.is_empty());
        fields.insert("name", primary.clone());
        fields.insert("protocolPreferences", primary.as_ref().clone());
        fields.insert("family", primary.clone());
        assert_eq!(fields.origin_groups().count(), 1);
        fields.insert("protocolPreferences", fallback.clone());
        assert_eq!(fields.len(), 3);
        assert!(Arc::ptr_eq(&fields["family"], &primary));
        assert!(Arc::ptr_eq(&fields["name"], &primary));
        assert!(Arc::ptr_eq(&fields["protocolPreferences"], &fallback));
        assert!(fields.get("missing").is_none());

        let expanded = BTreeMap::from([
            ("family", &primary),
            ("name", &primary),
            ("protocolPreferences", &fallback),
        ]);
        let bytes = serde_json::to_vec(&fields).unwrap();
        assert_eq!(bytes, serde_json::to_vec(&expanded).unwrap());
        assert_eq!(
            serde_json::from_slice::<FieldProvenance>(&bytes).unwrap(),
            fields
        );

        fields.insert("protocolPreferences", primary.clone());
        fields.shrink_to_fit();
        assert_eq!(fields.origin_groups().count(), 1);
        assert_eq!(fields.slots_bytes(), size_of::<OriginFields>());
    }

    #[test]
    fn unknown_fields_and_scoped_conflicts_keep_their_serialized_shape() {
        let expected = json!({
            "capabilities.reasoning": {
                "source": "models_dev_details",
                "revision": "winner-revision",
                "provider": "vendor",
                "sourceModelId": "vendor/model",
                "conflicts": [{
                    "source": "litellm",
                    "revision": "fallback-revision",
                    "provider": "other",
                    "sourceModelId": "other/model",
                    "value": false
                }]
            },
            "futureField": {"source":"future-source","revision":null}
        });
        let fields: FieldProvenance = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields["futureField"].source, "future-source");
        assert_eq!(serde_json::to_value(fields).unwrap(), expected);
    }
}
