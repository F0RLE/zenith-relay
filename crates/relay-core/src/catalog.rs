mod claude_desktop;
mod codex;
mod context;
mod order;
pub(crate) mod refresh;
mod registry;
mod rules;
mod speed;

pub use crate::model_metadata::ModelMetadataCatalog;
pub use claude_desktop::{
    claude_desktop_catalog_model_alias, claude_desktop_model_alias,
    claude_desktop_reasoning_model_alias,
};
pub(crate) use claude_desktop::{
    claude_desktop_model_alias_matches, is_claude_desktop_model_alias,
};
pub use codex::{
    CODEX_CATALOG_PRIORITY_BASE, CODEX_RELAY_CATALOG_HASH, apply_codex_ultra_from_official_model,
    codex_catalog_entry_is_compatible, codex_model_alias, codex_model_display_name,
    codex_model_is_picker_eligible, codex_model_is_picker_eligible_for, decode_codex_model_alias,
    normalize_codex_catalog_priorities, normalize_native_codex_catalog_entry,
    normalize_upstream_codex_catalog_entry, official_codex_mode_rows, official_codex_ultra_rows,
    publish_routed_codex_context, routed_codex_catalog_entry, source_row_declares_reasoning,
};
pub(crate) use codex::{
    codex_model_uses_public_id, codex_picker_title, declares_persistent, declares_ultra,
    set_codex_service_tiers,
};
pub use context::{
    deserialize_model_reasoning_allowed_levels, normalize_model_reasoning_allowed_levels,
    source_model_declares_image_input,
};
pub use order::{
    MAX_MODEL_LIST_LEN, ModelIdListError, canonicalize_known_reasoning_levels,
    canonicalize_reasoning_levels, is_degraded_route_model, is_valid_model_id,
    is_valid_model_token, merge_model_display_order, merge_model_display_positions, model_id_key,
    normalize_bounded_model_ids, normalize_model_ids, reasoning_level_rank, reasoning_policy_key,
    reasoning_policy_levels, validate_bounded_model_ids,
};
pub(crate) use order::{
    canonical_reasoning_level, filter_map_model_ids, merge_prepared_model_order, model_leaf,
    normalize_model_policy_map, try_filter_map_model_ids,
};
pub use registry::ModelRegistry;
pub use rules::ModelRules;
pub use speed::model_service_tiers;
pub(crate) use speed::{reference_service_tiers, transport_supports_service_tier};
pub mod context_policy;
pub use context_policy::{ModelContextPolicy, normalize_model_context_policies};

/// Byte budget for model discovery and client profile catalogs.
pub const MAX_MODEL_CATALOG_BYTES: usize = 4 * 1024 * 1024;
