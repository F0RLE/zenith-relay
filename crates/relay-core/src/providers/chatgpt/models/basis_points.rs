use super::{MAX_MODELS, ModelDiscoveryFailure, ModelDiscoveryFailureCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use url::Url;

mod diagnostics;
pub use diagnostics::{
    BasisPointsCatalogDiagnostics, BasisPointsModelDiagnostic, BasisPointsModelOutcome,
};

pub const BASIS_POINTS_ACCESS_ENDPOINT: &str =
    "https://bps.openai.com/basispoints/api/responses/access";
pub const MAX_BASIS_POINTS_ACCESS_BYTES: usize = 1024 * 1024;

/// Declared executable access, separate from reference capabilities and pricing.
#[derive(Clone, Debug, Deserialize)]
pub struct BasisPointsModel {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    available: Option<bool>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    model_picker_enabled: Option<bool>,
    #[serde(default)]
    policy: Option<ModelPolicy>,
    #[serde(default)]
    efforts: Option<Vec<ModelEffort>>,
}

#[derive(Clone, Debug, Deserialize)]
struct ModelPolicy {
    state: String,
}

#[derive(Clone, Debug, Deserialize)]
struct ModelEffort {
    value: String,
}

impl BasisPointsModel {
    pub fn reasoning_levels(&self) -> Option<Vec<String>> {
        self.efforts.as_ref().map(|efforts| {
            crate::catalog::canonicalize_reasoning_levels(
                efforts.iter().map(|effort| &effort.value),
            )
        })
    }

    pub(crate) fn supports_reasoning_effort(&self, effort: &str) -> bool {
        self.efforts.as_ref().is_none_or(|efforts| {
            let normalized = normalize_basis_points_reasoning_effort(effort);
            !normalized.is_empty()
                && efforts.iter().any(|declared| {
                    normalize_basis_points_reasoning_effort(&declared.value) == normalized
                })
        })
    }
}

/// The request codec and access checks must use the same BPS wire identifier.
pub(crate) fn normalize_basis_points_reasoning_effort(effort: &str) -> String {
    let effort = crate::catalog::canonical_reasoning_level(effort);
    match effort.as_str() {
        "max" => "xhigh".to_string(),
        _ => effort,
    }
}

#[derive(Clone, Debug, Default)]
pub struct BasisPointsModelAccess {
    models: Vec<BasisPointsModel>,
    positions: HashMap<String, usize>,
}

impl BasisPointsModelAccess {
    pub(crate) fn model(&self, id: &str) -> Option<&BasisPointsModel> {
        let position = if id.bytes().any(|byte| byte.is_ascii_uppercase()) {
            self.positions.get(&id.to_ascii_lowercase())
        } else {
            self.positions.get(id)
        }?;
        self.models.get(*position)
    }

    pub fn model_ids(&self) -> Vec<String> {
        self.models.iter().map(|model| model.id.clone()).collect()
    }

    pub fn manifest(&self) -> Value {
        json!({"models":self.models.iter().enumerate().map(|(priority, model)| {
            let display_name = model
                .label
                .as_deref()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .unwrap_or(&model.id);
            let mut entry = json!({"slug":model.id,"priority":priority,"display_name":display_name});
            if let Some(levels) = model.reasoning_levels() {
                entry["supported_reasoning_levels"] = json!(levels.into_iter().map(|effort| json!({"effort":effort,"description":""})).collect::<Vec<_>>());
            }
            entry
        }).collect::<Vec<_>>()})
    }
}

/// Derive access beside the configured Responses endpoint, including loopback
/// fixtures. Never substitute the native ChatGPT discovery endpoint.
pub fn basis_points_access_url(responses_url: &Url) -> Option<Url> {
    let mut url = responses_url.clone();
    url.path_segments_mut().ok()?.pop_if_empty().push("access");
    url.set_query(Some("include_models=true"));
    Some(url)
}

pub fn parse_basis_points_model_access(
    bytes: &[u8],
) -> Result<BasisPointsModelAccess, ModelDiscoveryFailure> {
    parse_model_access(bytes, false).map(|(access, _)| access)
}

pub fn parse_basis_points_model_access_with_diagnostics(
    bytes: &[u8],
) -> Result<(BasisPointsModelAccess, BasisPointsCatalogDiagnostics), ModelDiscoveryFailure> {
    parse_model_access(bytes, true)
}

fn parse_model_access(
    bytes: &[u8],
    collect_diagnostics: bool,
) -> Result<(BasisPointsModelAccess, BasisPointsCatalogDiagnostics), ModelDiscoveryFailure> {
    #[derive(Deserialize)]
    struct Envelope {
        allowed: Option<bool>,
        #[serde(default)]
        model_catalog: Option<Catalog>,
    }
    #[derive(Deserialize)]
    struct Catalog {
        models: Option<Vec<Value>>,
        #[serde(default)]
        restricted_models: Vec<String>,
    }
    let invalid = || ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidResponse);
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let allowed = envelope.allowed.ok_or_else(invalid)?;
    let mut diagnostics = BasisPointsCatalogDiagnostics {
        access_allowed: allowed,
        received_models: envelope
            .model_catalog
            .as_ref()
            .and_then(|catalog| catalog.models.as_ref())
            .map_or(0, Vec::len),
        ..Default::default()
    };
    if !allowed {
        if collect_diagnostics
            && let Some(models) = envelope.model_catalog.and_then(|catalog| catalog.models)
        {
            for (row, model) in models.iter().enumerate() {
                diagnostics.observe(
                    row,
                    diagnostics.model_id(model),
                    BasisPointsModelOutcome::AccessDenied,
                );
            }
        }
        return Ok((BasisPointsModelAccess::default(), diagnostics));
    }
    let catalog = envelope.model_catalog.ok_or_else(invalid)?;
    let raw_models = catalog.models.ok_or_else(invalid)?;
    if raw_models.len() > MAX_MODELS || catalog.restricted_models.len() > MAX_MODELS {
        return Err(invalid());
    }
    let restricted = catalog
        .restricted_models
        .iter()
        .map(|id| crate::model_id_key(id))
        .collect::<HashSet<_>>();
    let mut access = BasisPointsModelAccess::default();
    for (row, raw_model) in raw_models.into_iter().enumerate() {
        // Diagnose the same decision that supplies executable access; do not
        // reconstruct it with a second set of filtering rules.
        let model_id = collect_diagnostics
            .then(|| diagnostics.model_id(&raw_model))
            .flatten();
        let Ok(mut model) = serde_json::from_value::<BasisPointsModel>(raw_model) else {
            if collect_diagnostics {
                diagnostics.observe(row, model_id, BasisPointsModelOutcome::MalformedRow);
            }
            continue;
        };
        let normalized_id = model.id.trim();
        let id_key = crate::model_id_key(normalized_id);
        let outcome = if !crate::is_valid_model_token(normalized_id) {
            BasisPointsModelOutcome::InvalidId
        } else if restricted.contains(&id_key) {
            BasisPointsModelOutcome::Restricted
        } else if model.available == Some(false) {
            BasisPointsModelOutcome::Unavailable
        } else if model.enabled == Some(false) {
            BasisPointsModelOutcome::Disabled
        } else if model.model_picker_enabled == Some(false) {
            BasisPointsModelOutcome::PickerDisabled
        } else if model.policy.as_ref().is_some_and(|policy| {
            matches!(
                policy.state.as_str(),
                "disabled" | "unconfigured" | "denied" | "blocked"
            )
        }) {
            BasisPointsModelOutcome::PolicyBlocked
        } else if let Entry::Vacant(position) = access.positions.entry(id_key) {
            position.insert(access.models.len());
            BasisPointsModelOutcome::Accepted
        } else {
            BasisPointsModelOutcome::Duplicate
        };
        if collect_diagnostics {
            diagnostics.observe(row, model_id, outcome);
        }
        if outcome == BasisPointsModelOutcome::Accepted {
            model.id = normalized_id.to_string();
            access.models.push(model);
        }
    }
    Ok((access, diagnostics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_catalog_diagnostics_preserve_access_without_detail_allocations() {
        let bytes = br#"{"allowed":true,"model_catalog":{"models":[{"id":"available"},{"id":"blocked","enabled":false},{"id":"restricted"},{"id":"available"},{"id":42}],"restricted_models":["restricted"]}}"#;
        let (quiet, quiet_diagnostics) = parse_model_access(bytes, false).unwrap();
        let (debug, debug_diagnostics) = parse_model_access(bytes, true).unwrap();
        assert_eq!(quiet.model_ids(), debug.model_ids());
        assert_eq!(quiet.model_ids(), ["available"]);
        assert!(quiet_diagnostics.models.is_empty());
        assert_eq!(quiet_diagnostics.models.capacity(), 0);
        assert_eq!(debug_diagnostics.models.len(), 5);
        assert_eq!(debug_diagnostics.accepted_models, 1);
    }

    #[test]
    fn reasoning_access_matches_wire_aliases_without_inventing_levels() {
        let access = parse_basis_points_model_access(
            br#"{"allowed":true,"model_catalog":{"models":[
                {"id":"explicit","efforts":[{"value":"max"},{"value":"future"},{"value":" "}]},
                {"id":"empty","efforts":[]},
                {"id":"unspecified"}
            ]}}"#,
        )
        .unwrap();
        let explicit = access.model("EXPLICIT").unwrap();
        assert!(access.model("explicit-other").is_none());
        assert!(access.model(" explicit ").is_none());
        for alias in [
            "max",
            "xhigh",
            "x-high",
            "extra-high",
            "extra_high",
            "very_high",
            "Very high",
            "x_high",
            " MAX ",
        ] {
            assert!(explicit.supports_reasoning_effort(alias), "{alias}");
            assert_eq!(normalize_basis_points_reasoning_effort(alias), "xhigh");
        }
        assert!(explicit.supports_reasoning_effort(" FUTURE "));
        assert!(!explicit.supports_reasoning_effort("medium"));
        assert!(!explicit.supports_reasoning_effort(" "));
        assert!(!access.models[1].supports_reasoning_effort("max"));
        assert!(access.models[2].supports_reasoning_effort("future"));
        assert_eq!(explicit.reasoning_levels().unwrap(), ["max", "future"]);
    }

    #[test]
    fn access_is_authoritative_preserves_source_order_and_all_efforts() {
        let access = parse_basis_points_model_access(&serde_json::to_vec(&json!({
            "allowed":true,"model_catalog":{"models":[
                {"id":"gpt-test-b","efforts":[{"value":"high"},{"value":"ultra"},{"value":"future"}]},
                {"id":"gpt-test-a"},{"id":"restricted"},{"id":"disabled","enabled":false},
                {"id":"unconfigured","policy":{"state":"unconfigured"}},
                {"id":" GPT-TEST-B ","efforts":[{"value":"none"}]}
            ],"restricted_models":["restricted"]}
        })).unwrap()).unwrap();
        assert_eq!(access.model_ids(), ["gpt-test-b", "gpt-test-a"]);
        let first = access.model("GPT-TEST-B").unwrap();
        assert_eq!(
            first.reasoning_levels().unwrap(),
            ["high", "ultra", "future"]
        );
        assert_eq!(access.models[1].reasoning_levels(), None);
        assert_eq!(access.manifest()["models"][0]["slug"], "gpt-test-b");
        assert_eq!(
            access.manifest()["models"][0]["display_name"].as_str(),
            Some("gpt-test-b")
        );
        assert!(
            parse_basis_points_model_access(br#"{"allowed":false}"#)
                .unwrap()
                .models
                .is_empty()
        );
        assert!(
            parse_basis_points_model_access(br#"{"allowed":true,"model_catalog":{"models":[]}}"#)
                .unwrap()
                .models
                .is_empty()
        );
        let malformed_row = parse_basis_points_model_access(
            br#"{"allowed":true,"model_catalog":{"models":[
                {"id":"gpt-valid"},
                {"id":"gpt-bad","enabled":"yes"},
                {"id":"gpt-valid-2","policy":{"state":42}},
                {"id":"gpt-valid-3","label":"  Readable label  "},
                {"id":"  gpt-trimmed  "},
                {"id":"gpt has-space"},
                {"id":"gpt\tcontrol"}
            ]}}"#,
        )
        .unwrap();
        assert_eq!(
            malformed_row.model_ids(),
            ["gpt-valid", "gpt-valid-3", "gpt-trimmed"]
        );
        assert_eq!(
            malformed_row.manifest()["models"][1]["display_name"],
            "Readable label"
        );
        for raw in [
            br#"{}"#.as_slice(),
            br#"{"allowed":true}"#,
            br#"{"allowed":true,"model_catalog":{"models":null}}"#,
        ] {
            assert!(parse_basis_points_model_access(raw).is_err());
        }
    }
}
