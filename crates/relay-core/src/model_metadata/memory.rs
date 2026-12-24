//! Retained catalog payload accounting, not an allocator or process heap profile.
//! Container node slack, allocator headers and temporary refresh trees are excluded.
use super::*;
use std::{collections::HashSet, mem::size_of};

#[derive(Default)]
struct PayloadBytes {
    bytes: usize,
    shared: HashSet<*const u8>,
}

impl PayloadBytes {
    fn string(&mut self, value: &str) {
        self.bytes += value.len();
    }

    fn owned(&mut self, value: &String) {
        self.bytes += value.capacity();
    }

    #[expect(
        clippy::ptr_arg,
        reason = "Heap accounting needs owned capacity; static borrowed labels allocate nothing"
    )]
    fn label(&mut self, value: &Cow<'static, str>) {
        self.bytes += match value {
            Cow::Owned(value) => value.capacity(),
            Cow::Borrowed(_) => 0,
        };
    }

    fn optional(&mut self, value: &Option<String>) {
        if let Some(value) = value {
            self.owned(value);
        }
    }

    fn strings(&mut self, values: &Vec<String>) {
        self.bytes += values.capacity() * size_of::<String>();
        for value in values {
            self.owned(value);
        }
    }

    fn details(&mut self, details: &ModelDetails) {
        self.bytes += size_of::<ModelDetails>();
        for value in [
            &details.description,
            &details.license,
            &details.model_type,
            &details.deprecation_date,
            &details.expiration_date,
            &details.successor_model,
            &details.alias_target,
            &details.recommended_api,
        ] {
            self.optional(value);
        }
        self.strings(&details.input_formats);
        self.strings(&details.output_formats);
        self.strings(&details.supported_parameters);
        self.strings(&details.supported_endpoints);
        self.bytes += details.links.capacity() * size_of::<ReferenceLink>();
        for link in &details.links {
            self.owned(&link.url);
            self.optional(&link.label);
            self.optional(&link.kind);
        }
        self.bytes += details.benchmarks.capacity() * size_of::<Benchmark>();
        for benchmark in &details.benchmarks {
            self.owned(&benchmark.name);
            self.owned(&benchmark.source);
            self.optional(&benchmark.date);
            self.optional(&benchmark.metric);
            self.optional(&benchmark.dataset);
            self.optional(&benchmark.variant);
            self.optional(&benchmark.harness);
            self.optional(&benchmark.version);
        }
        self.bytes += details.apis.capacity() * size_of::<ApiDetails>();
        for api in &details.apis {
            self.owned(&api.protocol);
            self.optional(&api.reasoning_field);
            self.optional(&api.max_tokens_field);
            for values in [&api.tool_choice, &api.tool_freeform, &api.tool_updates]
                .into_iter()
                .flatten()
            {
                self.strings(values);
            }
        }
        self.bytes += details.cache.capacity() * size_of::<CacheDetails>();
        for cache in &details.cache {
            self.owned(&cache.kind);
            self.strings(&cache.ttl);
            self.strings(&cache.targets);
        }
    }

    fn shared_string(&mut self, value: &Option<Arc<str>>) {
        if let Some(value) = value
            && self.shared.insert(value.as_ptr())
        {
            self.string(value);
        }
    }

    fn json(&mut self, value: &Value) {
        match value {
            Value::String(value) => self.owned(value),
            Value::Array(values) => {
                self.bytes += values.capacity() * size_of::<Value>();
                for value in values {
                    self.json(value);
                }
            }
            Value::Object(values) => {
                self.bytes += values.len() * size_of::<(String, Value)>();
                for (key, value) in values {
                    self.owned(key);
                    self.json(value);
                }
            }
            _ => {}
        }
    }
}

impl ModelMetadataCatalog {
    /// Snapshot entries/indices are Arc-owned. Count each region once, not once
    /// per handle; provenance is separate from model payloads to avoid overlap.
    pub fn memory_diagnostics(&self) -> Vec<crate::diagnostics::CacheMemoryDiagnostics> {
        let mut models = PayloadBytes::default();
        let mut provenance = PayloadBytes::default();
        let mut seen_origins = HashSet::new();
        let mut fields = 0;
        for (key, metadata) in self.entries.iter() {
            models.bytes += size_of::<(String, ModelMetadata)>();
            models.owned(key);
            models.owned(&metadata.source_model_id);
            models.owned(&metadata.provider);
            models.optional(&metadata.canonical_model_id);
            models.strings(&metadata.aliases);
            if let Some(details) = metadata.details.as_deref() {
                models.details(details);
            }
            models.bytes += metadata.protocol_preferences.capacity() * size_of::<crate::WireApi>();
            for value in [
                &metadata.family,
                &metadata.name,
                &metadata.release_date,
                &metadata.last_updated,
                &metadata.status,
                &metadata.knowledge,
            ] {
                models.optional(value);
            }
            let caps = &metadata.capabilities;
            models.optional(&caps.reasoning_source);
            models.bytes += caps.reasoning_methods.capacity() * size_of::<ReasoningMethod>();
            models.optional(&caps.default_reasoning_effort);
            for values in [
                &caps.reasoning_effort_levels,
                &caps.reasoning_modes,
                &caps.input_modalities,
                &caps.output_modalities,
            ] {
                models.strings(values);
            }
            models.bytes += caps.service_tiers.capacity() * size_of::<crate::DefaultServiceTier>();
            fields += metadata.field_provenance.len();
            provenance.bytes += metadata.field_provenance.slots_bytes();
            for origin in metadata.field_provenance.origin_groups() {
                if !seen_origins.insert(Arc::as_ptr(origin)) {
                    continue;
                }
                provenance.bytes += size_of::<MetadataFieldProvenance>();
                provenance.label(&origin.source);
                provenance.shared_string(&origin.revision);
                provenance.shared_string(&origin.provider);
                provenance.shared_string(&origin.source_model_id);
                provenance.strings(&origin.corroborated_by);
                provenance.bytes +=
                    origin.conflicts.capacity() * size_of::<MetadataFieldConflict>();
                for conflict in &origin.conflicts {
                    provenance.label(&conflict.source);
                    provenance.shared_string(&conflict.revision);
                    provenance.shared_string(&conflict.provider);
                    provenance.shared_string(&conflict.source_model_id);
                    provenance.json(&conflict.value);
                }
            }
        }
        let mut indices = PayloadBytes::default();
        for (key, value) in self.leaf_matches.iter() {
            indices.bytes += size_of::<(String, String)>();
            indices.owned(key);
            indices.owned(value);
        }
        for key in self.ambiguous_leaves.iter() {
            indices.bytes += size_of::<String>();
            indices.owned(key);
        }
        for index in [&self.alias_matches, &self.family_providers] {
            for (key, value) in index.iter() {
                indices.bytes += size_of::<(String, Option<String>)>();
                indices.owned(key);
                indices.optional(value);
            }
        }
        [
            ("model_metadata_models", self.entries.len(), models.bytes),
            ("model_metadata_provenance", fields, provenance.bytes),
            (
                "model_metadata_indices",
                self.leaf_matches.len()
                    + self.ambiguous_leaves.len()
                    + self.alias_matches.len()
                    + self.family_providers.len(),
                indices.bytes,
            ),
        ]
        .into_iter()
        .map(
            |(key, entries, bytes)| crate::diagnostics::CacheMemoryDiagnostics {
                key,
                entries: Some(entries),
                bytes: Some(bytes),
                limit_bytes: None,
                basis: "retained_payload",
            },
        )
        .collect()
    }
}

#[cfg(test)]
mod benchmark_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_diagnostics_count_owned_label_capacity_not_static_labels() {
        let mut measured = PayloadBytes::default();
        measured.label(&Cow::Borrowed("models_dev"));
        assert_eq!(measured.bytes, 0);
        let mut future_source = String::with_capacity(128);
        future_source.push_str("future-source");
        let capacity = future_source.capacity();
        measured.label(&Cow::Owned(future_source));
        assert_eq!(measured.bytes, capacity);
    }

    #[test]
    fn memory_diagnostics_count_shared_origins_once_and_keep_contents_private() {
        let revision: Arc<str> = "source-revision".into();
        let revisions = provenance::SourceRevisions::from([("models_dev", Some(revision.clone()))]);
        let catalog = ModelMetadataCatalog::from_metadata_payload(
            serde_json::json!({
                "synthetic/example":{"name":"private-model-label","family":"synthetic"},
                "synthetic/another":{"name":"Other"}
            }),
            None,
            &revisions,
        )
        .unwrap();
        let example = &catalog
            .resolve("synthetic/example")
            .unwrap()
            .field_provenance;
        let another = &catalog
            .resolve("synthetic/another")
            .unwrap()
            .field_provenance;
        assert!(Arc::ptr_eq(&example["name"], &example["family"]));
        assert!(Arc::ptr_eq(
            &example["protocolPreferences"],
            &another["protocolPreferences"]
        ));
        assert!(Arc::ptr_eq(
            another["name"].revision.as_ref().unwrap(),
            &revision
        ));
        let snapshot = catalog.memory_diagnostics();
        assert_eq!(snapshot.len(), 3);
        assert!(snapshot.iter().all(|region| region.bytes.unwrap() > 0));
        let provenance = &snapshot[1];
        let policy_revision = example["protocolPreferences"].revision.as_ref().unwrap();
        let shared_bytes = revision.len() + policy_revision.len();
        assert_eq!(provenance.entries, Some(5));
        assert_eq!(
            provenance.bytes,
            Some(
                example.slots_bytes()
                    + another.slots_bytes()
                    + 3 * size_of::<MetadataFieldProvenance>()
                    + shared_bytes
            )
        );
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("private-model-label")
        );
    }
}
