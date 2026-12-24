use super::{
    CatalogQuality, FieldConfidence, MetadataSourceStatus, ModelDisplayIdentity, ModelMetadata,
    ModelMetadataCatalog, ModelMetadataError, catalog::ModelReference,
    display_projection::sort_model_entries, model_order_revision,
};
use crate::catalog_io::{self, CatalogIoError};
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};

pub const MODEL_CATALOG_SCHEMA: &str = include_str!("../../catalog/model-catalog.schema.json");
// The consumer format expands each shared origin (including the revision)
// per field. This limit applies only to the offline, validated export.
const MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;

/// Public reference data only. Participant inventory, routes, saved display
/// overrides, prices, credentials, and usage are not inputs to this export.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicModelCatalog {
    #[serde(rename = "$schema")]
    pub schema: String,
    pub schema_version: u32,
    pub order_revision: String,
    pub metadata_revision: Option<String>,
    pub fetched_at_ms: Option<u64>,
    pub stale: bool,
    pub sources: BTreeMap<String, MetadataSourceStatus>,
    pub quality: CatalogQuality,
    pub models: Vec<PublicModelCatalogEntry>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicModelCatalogEntry {
    pub id: String,
    pub position: usize,
    pub identity: ModelDisplayIdentity,
    pub metadata: ModelMetadata,
    pub field_confidence: BTreeMap<String, FieldConfidence>,
}

impl ModelMetadataCatalog {
    pub fn export_reference_catalog(&self) -> PublicModelCatalog {
        let entries = self.entries.iter().map(|(id, metadata)| {
            let reference = ModelReference {
                metadata: Some(metadata),
            };
            let order = reference.order_key(id, self.resolved_provider(metadata));
            (metadata, id.as_str(), order)
        });
        let models = sort_model_entries(entries)
            .into_iter()
            .enumerate()
            .map(
                |(position, (metadata, id, order))| PublicModelCatalogEntry {
                    identity: order.identity,
                    field_confidence: metadata
                        .field_provenance
                        .iter()
                        .filter_map(|(field, origin)| {
                            let grade = self.evidence(metadata, field, origin)?;
                            Some((field.to_owned(), grade))
                        })
                        .collect(),
                    metadata: metadata.clone(),
                    id: id.to_owned(),
                    position,
                },
            )
            .collect();
        PublicModelCatalog {
            schema: "model-catalog.schema.json".into(),
            schema_version: 2,
            order_revision: model_order_revision().into(),
            metadata_revision: self.revision.clone(),
            fetched_at_ms: self.fetched_at_ms,
            stale: self.stale,
            sources: self.sources.clone(),
            quality: (*self.quality).clone(),
            models,
        }
    }

    /// Replace the generated file atomically. A missing public reference is
    /// an error, rather than a successful empty catalog.
    pub fn write_reference_catalog(&self, path: &Path) -> Result<bool, ModelMetadataError> {
        if self.entries.is_empty() {
            return Err(ModelMetadataError::InvalidCatalog);
        }
        let exported = serde_json::to_value(self.export_reference_catalog())
            .map_err(|_| ModelMetadataError::InvalidCatalog)?;
        let schema = serde_json::from_str(MODEL_CATALOG_SCHEMA)
            .map_err(|_| ModelMetadataError::InvalidCatalog)?;
        jsonschema::options()
            .offline()
            .build(&schema)
            .map_err(|_| ModelMetadataError::InvalidCatalog)?
            .validate(&exported)
            .map_err(|_| ModelMetadataError::InvalidCatalog)?;
        catalog_io::write_json_if_changed(path, &exported, MAX_EXPORT_BYTES).map_err(|error| {
            match error {
                CatalogIoError::TooLarge => ModelMetadataError::CacheTooLarge,
                CatalogIoError::InvalidJson => ModelMetadataError::InvalidCatalog,
                _ => ModelMetadataError::Io,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_metadata::reference::merge_reference_records;
    use serde_json::{Value, json};
    use std::fs;

    #[test]
    fn reference_export_preserves_order_and_scoped_field_origins() {
        const CANONICAL: &str = "openai/gpt-5.4";
        const HOSTED: &str = "openrouter/openai/gpt-5.4";
        const CLAUDE: &str = "anthropic/claude-sonnet-4";

        let records = merge_reference_records(
            json!({
                (CANONICAL): {"name": "Canonical GPT", "limit": {"output": 100}},
                (CLAUDE): {"name": "Claude Sonnet 4"}
            }),
            Some(json!({"openrouter": {"models": {
                (CANONICAL): {"name": "Hosted GPT", "limit": {"output": 200}}
            }}})),
            Some(json!({"data": [{"id": CANONICAL, "name": "Alternate GPT"}]})),
            None,
        )
        .unwrap();
        let catalog = ModelMetadataCatalog::from_metadata_payload(
            Value::Object(records.into_iter().collect()),
            Some("merged-fixture".into()),
            &BTreeMap::from([
                ("models_dev_details", Some("details-fixture".into())),
                ("openrouter", Some("router-fixture".into())),
            ]),
        )
        .unwrap();

        let root = crate::test_support::temp_root("reference-export");
        let path = root.join("model-catalog.json");
        let written = catalog.write_reference_catalog(&path);
        let output = fs::read(&path);
        if path.is_file() {
            fs::remove_file(&path).unwrap();
        }
        fs::remove_dir(root).unwrap();
        assert!(written.unwrap());
        let exported: Value = serde_json::from_slice(&output.unwrap()).unwrap();

        assert_eq!(exported["metadataRevision"], "merged-fixture");
        let models = exported["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        for (position, (entry, id)) in models.iter().zip([CANONICAL, HOSTED, CLAUDE]).enumerate() {
            assert_eq!(entry["id"], id);
            assert_eq!(entry["position"], position);
            assert_eq!(entry["metadata"]["sourceModelId"], id);
        }
        assert_eq!(models[0]["metadata"]["capabilities"]["outputLimit"], 100);
        let hosted = &models[1];
        assert_eq!(hosted["identity"], models[0]["identity"]);
        assert_eq!(hosted["identity"]["provider"], "openai");
        assert_eq!(hosted["metadata"]["provider"], "openrouter");
        assert_eq!(hosted["metadata"]["canonicalModelId"], CANONICAL);
        assert_eq!(hosted["metadata"]["capabilities"]["outputLimit"], 200);
        assert_eq!(
            hosted["metadata"]["fieldProvenance"]["name"],
            json!({
                "source": "models_dev_details",
                "revision": "details-fixture",
                "provider": "openrouter",
                "sourceModelId": HOSTED,
                "conflicts": [{
                    "source": "openrouter",
                    "revision": "router-fixture",
                    "provider": "openrouter",
                    "sourceModelId": HOSTED,
                    "value": "Alternate GPT"
                }]
            })
        );

        let schema = serde_json::from_str(MODEL_CATALOG_SCHEMA).unwrap();
        let validator = jsonschema::options().offline().build(&schema).unwrap();
        for origin in [
            "/models/1/metadata/fieldProvenance/name",
            "/models/1/metadata/fieldProvenance/name/conflicts/0",
        ] {
            let mut malformed = exported.clone();
            malformed.pointer_mut(origin).unwrap()["unexpected"] = json!(true);
            assert!(!validator.is_valid(&malformed));
        }
    }
}
