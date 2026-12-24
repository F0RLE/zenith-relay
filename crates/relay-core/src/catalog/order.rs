use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    convert::Infallible,
};

#[cfg(test)]
mod saved_order_tests;

const MAX_MODEL_ID_BYTES: usize = 256;
const UNKNOWN_REASONING_RANK: u8 = 8;
/// Shared ceiling for a stored model list. Callers count the input length,
/// including blanks, before trimming and de-duplication.
pub const MAX_MODEL_LIST_LEN: usize = 4_096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelIdListError {
    TooLarge,
    InvalidId,
}

#[derive(Clone, Copy)]
enum KnownModelFamily {
    OpenAi,
    Anthropic,
    Gemini,
    Grok,
    Zai,
}

/// Checks the common persisted model-ID boundary after callers trim their input.
pub fn is_valid_model_id(model_id: &str) -> bool {
    !model_id.is_empty()
        && model_id.len() <= MAX_MODEL_ID_BYTES
        && !model_id.chars().any(char::is_control)
}

/// OpenAI's internal downgrade route, for example `gpt-6-astra-degrade2-luna-...`.
/// A numbered `degrade` segment is not a model Relay can send.
pub fn is_degraded_route_model(model_id: &str) -> bool {
    model_id
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(is_degrade_level_segment)
}

fn is_degrade_level_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let prefix = b"degrade";
    bytes.len() > prefix.len()
        && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
        && bytes[prefix.len()..].iter().all(u8::is_ascii_digit)
}

/// Checks a model ID that must be safe to use as one unescaped protocol token.
pub fn is_valid_model_token(model_id: &str) -> bool {
    is_valid_model_id(model_id) && !model_id.chars().any(char::is_whitespace)
}

/// Returns the persisted reasoning-policy key for a model. Known vendor
/// families share one operator choice; unknown models retain a per-model
/// setting because there is no safe grouping evidence.
pub fn reasoning_policy_key(model: &str) -> String {
    let leaf = model_leaf(model).to_ascii_lowercase();
    match known_model_family(&leaf) {
        Some(KnownModelFamily::OpenAi) => "group:openai".to_string(),
        Some(KnownModelFamily::Anthropic) => "group:anthropic".to_string(),
        Some(KnownModelFamily::Gemini) => "group:gemini".to_string(),
        Some(KnownModelFamily::Grok) => "group:grok".to_string(),
        Some(KnownModelFamily::Zai) => "group:zai".to_string(),
        None => model_id_key(model),
    }
}

/// Looks up the shared policy first, then preserves a saved model-specific
/// setting from earlier Relay versions until the user edits that model.
///
/// A present empty vector is an explicit "disable every reported mode"
/// override; `None` means no override and therefore allows provider defaults.
pub fn reasoning_policy_levels<'a>(
    policies: &'a BTreeMap<String, Vec<String>>,
    model: &str,
) -> Option<&'a [String]> {
    let key = reasoning_policy_key(model);
    policies
        .get(&key)
        .or_else(|| policies.get(&model_id_key(model)))
        .map(Vec::as_slice)
}

/// Canonical identity for catalog entries and saved policies. Display aliases
/// for very high map to OpenAI's `xhigh`; other provider values stay intact.
pub(crate) fn canonical_reasoning_level(level: &str) -> String {
    let level = level.trim().to_ascii_lowercase();
    match level.replace(['-', ' '], "_").as_str() {
        "x_high" | "very_high" | "extra_high" | "veryhigh" | "extrahigh" => "xhigh".into(),
        _ => level,
    }
}

/// Normalizes effort identifiers and keeps every level in the order used by
/// Codex and the Relay picker. Provider-specific/unknown identifiers remain
/// available after the known levels, preserving their first-seen order.
pub fn canonicalize_reasoning_levels<I, S>(levels: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    sort_reasoning_levels(levels, true)
}

/// Reference catalogs can advertise only the recognized effort identifiers.
pub fn canonicalize_known_reasoning_levels<I, S>(levels: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    sort_reasoning_levels(levels, false)
}

fn sort_reasoning_levels<I, S>(levels: I, keep_unknown: bool) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for level in levels {
        let level = canonical_reasoning_level(level.as_ref());
        let rank = canonical_reasoning_rank(&level);
        if !level.is_empty()
            && (keep_unknown || rank != UNKNOWN_REASONING_RANK)
            && seen.insert(level.clone())
        {
            ordered.push((rank, level));
        }
    }
    ordered.sort_by_key(|(rank, _)| *rank);
    ordered.into_iter().map(|(_, level)| level).collect()
}

pub fn reasoning_level_rank(level: &str) -> u8 {
    canonical_reasoning_rank(&canonical_reasoning_level(level))
}

fn canonical_reasoning_rank(level: &str) -> u8 {
    match level {
        "none" => 0,
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        "ultra" => 7,
        _ => UNKNOWN_REASONING_RANK,
    }
}

/// Applies an operator's saved order while retaining discovery order for new
/// models. Catalog-aware callers use `ModelMetadataCatalog::merge_display_order`.
pub fn merge_model_display_order<I, S>(models: I, saved_order: &[String]) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if saved_order.is_empty() {
        return normalize_model_ids(models);
    }
    let prepared = filter_map_model_ids(models, |model, key| {
        Some((model.to_owned(), key.to_owned(), ()))
    });
    merge_prepared_model_order(prepared, saved_order, |_| None)
}

/// Keep new models beside their saved provider block without moving any
/// saved anchors. Rows already carry unique normalized keys in default order.
pub(crate) fn merge_prepared_model_order<T>(
    mut catalog: Vec<(String, String, T)>,
    saved_order: &[String],
    group_for: impl Fn(&T) -> Option<&str>,
) -> Vec<String> {
    if let Some(positions) = saved_model_positions(&catalog, saved_order, group_for) {
        return positions
            .into_iter()
            .map(|position| std::mem::take(&mut catalog[position].0))
            .collect();
    }
    catalog.into_iter().map(|(model, _, _)| model).collect()
}

fn saved_model_positions<T>(
    catalog: &[(String, String, T)],
    saved_order: &[String],
    group_for: impl Fn(&T) -> Option<&str>,
) -> Option<Vec<usize>> {
    if saved_order.is_empty() {
        return None;
    }
    let catalog_positions = catalog
        .iter()
        .enumerate()
        .map(|(position, (_, key, _))| (key.as_str(), position))
        .collect::<BTreeMap<_, _>>();
    let anchors = saved_order
        .iter()
        .filter_map(|model| catalog_positions.get(model_id_key(model).as_str()).copied());
    merge_positions(catalog.len(), anchors, |i| group_for(&catalog[i].2))
}

/// Merge one publisher block in default catalog order. Positions are zero-based;
/// using them instead of normalized IDs keeps distinct, case-sensitive rows intact.
pub fn merge_model_display_positions(
    count: usize,
    anchors: impl IntoIterator<Item = usize>,
) -> Vec<usize> {
    merge_positions(count, anchors, |_| None).unwrap_or_else(|| (0..count).collect())
}

fn merge_positions<'a>(
    count: usize,
    anchors: impl IntoIterator<Item = usize>,
    group_for: impl Fn(usize) -> Option<&'a str>,
) -> Option<Vec<usize>> {
    let mut saved = vec![false; count];
    let mut ordered = Vec::with_capacity(count);
    for position in anchors {
        if position < count && !saved[position] {
            saved[position] = true;
            ordered.push(position);
        }
    }
    if ordered.is_empty() {
        return None;
    }
    // Compare default positions and the groups already attached to those rows.
    let model_groups = (0..count).map(group_for).collect::<Vec<_>>();
    for model_position in 0..count {
        if saved[model_position] {
            continue;
        }
        let insert_in_group = model_groups[model_position].and_then(|group| {
            let mut after_group = None;
            for (position, &existing) in ordered.iter().enumerate() {
                if model_groups[existing] != Some(group) {
                    continue;
                }
                if existing > model_position {
                    return Some(position);
                }
                after_group = Some(position + 1);
            }
            after_group
        });
        let insert_at = insert_in_group.or_else(|| {
            ordered
                .iter()
                .position(|&existing| existing > model_position)
        });
        if let Some(insert_at) = insert_at {
            ordered.insert(insert_at, model_position);
        } else {
            ordered.push(model_position);
        }
    }
    Some(ordered)
}

/// Compare model IDs without regard to ASCII case or surrounding whitespace.
/// Callers keep the original spelling.
pub fn model_id_key(model: &str) -> String {
    model.trim().to_ascii_lowercase()
}

pub(crate) fn normalize_model_policy_map<T>(
    policies: BTreeMap<String, T>,
    invalid_id: &'static str,
    normalize_value: impl Fn(T) -> Result<T, &'static str>,
) -> Result<BTreeMap<String, T>, &'static str> {
    let mut normalized = BTreeMap::new();
    for (model_id, value) in policies {
        let model_id = model_id.trim();
        if !is_valid_model_id(model_id) {
            return Err(invalid_id);
        }
        // Validate every value, even if a later spelling replaces its key.
        let value = normalize_value(value)?;
        normalized.insert(model_id_key(model_id), value);
    }
    Ok(normalized)
}

/// Trim and de-duplicate model IDs while preserving the first spelling and
/// source order. This is the storage-normalization step shared by source
/// bindings and the runtime registry; it deliberately does not apply picker
/// grouping.
pub fn normalize_model_ids<I, S>(models: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    filter_map_model_ids(models, |model, _| Some(model.to_owned()))
}

/// Check the raw length and validate every nonblank trimmed ID.
pub fn validate_bounded_model_ids(models: &[String], limit: usize) -> Result<(), ModelIdListError> {
    if models.len() > limit {
        return Err(ModelIdListError::TooLarge);
    }
    for model in models {
        let model = model.trim();
        if !model.is_empty() && !is_valid_model_id(model) {
            return Err(ModelIdListError::InvalidId);
        }
    }
    Ok(())
}

/// Validate, then normalize while preserving the first spelling and order.
pub fn normalize_bounded_model_ids(
    models: Vec<String>,
    limit: usize,
) -> Result<Vec<String>, ModelIdListError> {
    validate_bounded_model_ids(&models, limit)?;
    Ok(normalize_model_ids(models))
}

/// Project each first spelling with the same key used to de-duplicate it.
pub(crate) fn filter_map_model_ids<I, S, T>(
    models: I,
    project: impl FnMut(&str, &str) -> Option<T>,
) -> Vec<T>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    try_filter_map_model_ids(models, |_, _| Ok::<_, Infallible>(()), project)
        .unwrap_or_else(|never| match never {})
}

/// Validate every nonblank input before projecting the first spelling.
pub(crate) fn try_filter_map_model_ids<I, S, T, E>(
    models: I,
    mut validate: impl FnMut(&str, &str) -> Result<(), E>,
    mut project: impl FnMut(&str, &str) -> Option<T>,
) -> Result<Vec<T>, E>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashMap::new();
    let mut normalized = Vec::new();
    for model_id in models {
        let model_id = model_id.as_ref().trim();
        if model_id.is_empty() {
            continue;
        }
        let key = model_id_key(model_id);
        validate(model_id, &key)?;
        if let Entry::Vacant(entry) = seen.entry(key) {
            normalized.extend(project(model_id, entry.key()));
            entry.insert(());
        }
    }
    Ok(normalized)
}

fn known_model_family(model: &str) -> Option<KnownModelFamily> {
    if is_openai_model(model) {
        Some(KnownModelFamily::OpenAi)
    } else if model.starts_with("claude-") {
        Some(KnownModelFamily::Anthropic)
    } else if model.starts_with("gemini-") {
        Some(KnownModelFamily::Gemini)
    } else if model.starts_with("grok-") {
        Some(KnownModelFamily::Grok)
    } else if model.starts_with("glm-") {
        Some(KnownModelFamily::Zai)
    } else {
        None
    }
}

pub(crate) fn model_leaf(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model).trim()
}

fn is_openai_model(model: &str) -> bool {
    let is_reasoning =
        model.starts_with('o') && model.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
    model.starts_with("gpt-")
        || model.starts_with("codex-")
        || is_reasoning
        || model.starts_with("text-")
        || model.starts_with("dall-e")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_policy_keys_use_the_last_value_but_check_every_entry() {
        let policies = BTreeMap::from([(" GPT-5 ".into(), 1), ("gpt-5".into(), 2)]);
        assert_eq!(
            normalize_model_policy_map(policies.clone(), "invalid model", Ok),
            Ok(BTreeMap::from([("gpt-5".into(), 2)]))
        );
        assert_eq!(
            normalize_model_policy_map(policies, "invalid model", |value| {
                (value == 2).then_some(value).ok_or("invalid value")
            }),
            Err("invalid value")
        );
        assert_eq!(
            normalize_model_policy_map(BTreeMap::from([(" \t ".into(), 1)]), "invalid model", Ok),
            Err("invalid model")
        );
    }

    #[test]
    fn both_model_id_lists_keep_first_spelling_and_qualified_identity() {
        let models = [
            "\u{2003}Host/GPT-5 ",
            "host/gpt-5",
            " GPT-5 ",
            "",
            "other/gpt-5",
            "host/É",
            "host/é",
        ];
        let expected = ["Host/GPT-5", "GPT-5", "other/gpt-5", "host/É", "host/é"];
        assert_eq!(normalize_model_ids(models), expected);
        assert_eq!(
            normalize_bounded_model_ids(models.map(String::from).to_vec(), models.len()).unwrap(),
            expected
        );
    }

    #[test]
    fn bounded_model_ids_check_raw_size_then_validate_nonblank_ids() {
        for (models, limit, expected) in [
            (
                vec!["ok".into(), "a".repeat(257)],
                4,
                Err(ModelIdListError::InvalidId),
            ),
            (
                vec![" A ".into(), "a".into(), " \t ".into()],
                2,
                Err(ModelIdListError::TooLarge),
            ),
            (
                vec!["bad\nid".into(), "".into()],
                1,
                Err(ModelIdListError::TooLarge),
            ),
            (vec!["bad\nid".into()], 1, Err(ModelIdListError::InvalidId)),
            (vec![" A ".into(), "a".into(), " \t ".into()], 3, Ok(())),
        ] {
            assert_eq!(validate_bounded_model_ids(&models, limit), expected);
            assert_eq!(
                normalize_bounded_model_ids(models, limit).map(|_| ()),
                expected
            );
        }
        assert_eq!(normalize_model_ids([" bad\nid "]), ["bad\nid"]);
    }

    #[test]
    fn saved_order_keeps_manual_anchors_and_inserts_new_models_by_discovery_order() {
        let ordered = merge_model_display_order(
            ["gpt-5.4", "gpt-6-astra", "gpt-5.5", "gpt-5.4-mini"],
            &["gpt-5.5".into(), "gpt-5.4".into()],
        );
        assert_eq!(
            ordered,
            ["gpt-6-astra", "gpt-5.5", "gpt-5.4", "gpt-5.4-mini"]
        );
        assert_eq!(
            ordered
                .iter()
                .filter(|model| ["gpt-5.5", "gpt-5.4"].contains(&model.as_str()))
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["gpt-5.5", "gpt-5.4"]
        );
    }

    #[test]
    fn model_id_validation_rejects_empty_control_and_oversized_values() {
        assert!(is_valid_model_id("gpt-test"));
        assert!(!is_valid_model_id(""));
        assert!(!is_valid_model_id("gpt\ntest"));
        assert!(!is_valid_model_id(&"x".repeat(MAX_MODEL_ID_BYTES + 1)));
        assert!(is_valid_model_token("gpt-test"));
        assert!(!is_valid_model_token("gpt test"));
        assert!(is_degraded_route_model(
            "gpt-6-astra-degrade2-luna-1p-codexswic-ev3"
        ));
        assert!(is_degraded_route_model(
            "The model `gpt-6-astra-degrade2-luna-1p-codexswic-ev3` does not exist"
        ));
        assert!(is_degraded_route_model("DEGRADE1"));
        assert!(!is_degraded_route_model("gpt-6-astra"));
        assert!(!is_degraded_route_model("degrade"));
        assert!(!is_degraded_route_model("degraded account"));
    }

    #[test]
    fn reasoning_levels_share_one_order_but_only_reference_filters_unknowns() {
        let levels = [
            "high",
            "vendor_z",
            "very_high",
            "max",
            "low",
            "medium",
            "vendor_a",
            "low",
            " x-high ",
        ];
        assert_eq!(
            canonicalize_reasoning_levels(levels),
            [
                "low", "medium", "high", "xhigh", "max", "vendor_z", "vendor_a"
            ]
        );
        assert_eq!(
            canonicalize_known_reasoning_levels(levels),
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            reasoning_level_rank(" extra-high "),
            reasoning_level_rank("xhigh")
        );
        assert_eq!(reasoning_level_rank("vendor_z"), 8);
    }

    #[test]
    fn reasoning_policy_uses_the_openai_company_group() {
        let policies = BTreeMap::from([
            ("group:openai".to_string(), vec!["high".to_string()]),
            ("vendor/private-a".to_string(), vec!["low".to_string()]),
        ]);

        assert_eq!(reasoning_policy_key("vendor/gpt-5.6"), "group:openai");
        assert_eq!(
            reasoning_policy_levels(&policies, "vendor/gpt-5.7").map(ToOwned::to_owned),
            Some(vec!["high".to_string()])
        );
        let gpt_policy = BTreeMap::from([("group:openai".to_string(), vec!["max".to_string()])]);
        assert_eq!(
            reasoning_policy_levels(&gpt_policy, "gpt-5.7").map(ToOwned::to_owned),
            Some(vec!["max".to_string()])
        );
        assert_eq!(reasoning_policy_key("o3"), "group:openai");
        assert_eq!(reasoning_policy_key("vendor/private-a"), "vendor/private-a");
        assert_eq!(
            reasoning_policy_levels(&policies, "vendor/private-a").map(ToOwned::to_owned),
            Some(vec!["low".to_string()])
        );
        assert_eq!(reasoning_policy_levels(&policies, "vendor/private-b"), None);
    }
}
