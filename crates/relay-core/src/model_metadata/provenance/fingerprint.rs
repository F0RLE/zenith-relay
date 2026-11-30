use super::{MARKER, resolve_slot, slots};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value};

/// Emit the original JSON for the merged revision, without expanding the tree.
pub(crate) struct ExpandedPayload<'a>(pub(crate) &'a Value);

impl Serialize for ExpandedPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(records) = self.0.as_object() {
            serializer.collect_map(records.iter().map(|(key, value)| (key, Record(value))))
        } else {
            self.0.serialize(serializer)
        }
    }
}

struct Record<'a>(&'a Value);

impl Serialize for Record<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(record) = self.0.as_object() else {
            return self.0.serialize(serializer);
        };
        let mut output = serializer.serialize_map(Some(record.len()))?;
        for (key, value) in record {
            if key == MARKER
                && let Some((Some(shared), fields)) = slots(value)
            {
                output.serialize_entry(key, &Fields { shared, fields })?;
            } else {
                output.serialize_entry(key, value)?;
            }
        }
        output.end()
    }
}

struct Fields<'a> {
    shared: &'a Value,
    fields: &'a Map<String, Value>,
}

impl Serialize for Fields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.fields
                .iter()
                .map(|(path, slot)| (path, resolve_slot(Some(self.shared), slot))),
        )
    }
}
