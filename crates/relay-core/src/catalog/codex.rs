use crate::DefaultServiceTier;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

mod shape;
pub use shape::{
    codex_catalog_entry_is_compatible, normalize_native_codex_catalog_entry,
    source_row_declares_reasoning,
};
use shape::{display_word, valid_model_id};

pub const CODEX_RELAY_ALIAS_PREFIX: &str = "zenith/";
pub const CODEX_RELAY_CATALOG_HASH: &str = "zenith-relay";
pub const CODEX_CATALOG_PRIORITY_BASE: u64 = 1_000;

mod entry;

pub use entry::{
    apply_codex_ultra_from_official_model, normalize_codex_catalog_priorities,
    normalize_upstream_codex_catalog_entry, official_codex_mode_rows, official_codex_ultra_rows,
    routed_codex_catalog_entry,
};
pub(crate) use entry::{declares_persistent, declares_ultra};

/// Publish a routed model's known maximum without borrowing Codex's defaults.
/// Provider-owned native cards retain their windows on the native path.
pub fn publish_routed_codex_context(catalog_entry: &mut Value, context_limit: Option<u64>) {
    let Some(catalog_object) = catalog_entry.as_object_mut() else {
        return;
    };
    for field in [
        "context_window",
        "max_context_window",
        "auto_compact_token_limit",
        "effective_context_window_percent",
    ] {
        catalog_object.remove(field);
    }
    if let Some(window) = context_limit.filter(|window| *window > 0) {
        catalog_object.insert("max_context_window".into(), window.into());
    }
}

/// Publish only modes supported by the reference and the configured transport.
pub(crate) fn set_codex_service_tiers(model: &mut Value, supported: &[DefaultServiceTier]) {
    let Some(model_fields) = model.as_object_mut() else {
        return;
    };
    let mut tiers = Vec::new();
    let mut aliases = Vec::new();
    for (tier, name, description) in [
        (
            DefaultServiceTier::Fast,
            "Fast",
            "Priority processing for faster responses.",
        ),
        (
            DefaultServiceTier::Ultrafast,
            "Ultrafast",
            "Ultrafast processing for latency-sensitive work.",
        ),
    ] {
        if !supported.contains(&tier) {
            continue;
        }
        // Codex displays the catalog description for Ultrafast verbatim;
        // an empty string suppresses its built-in fallback text.
        tiers.push(json!({"id": tier.as_openai_value(), "name": name, "description": description}));
        aliases.push(tier.as_str());
    }
    model_fields.insert("service_tiers".into(), json!(tiers));
    // Older Codex clients consume this field instead of service_tiers.
    model_fields.insert("additional_speed_tiers".into(), json!(aliases));
    model_fields.remove("default_service_tier");
    model_fields.remove("service_tier");
}

pub fn codex_model_alias(model: &str) -> String {
    format!(
        "{CODEX_RELAY_ALIAS_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(model.as_bytes())
    )
}

pub fn decode_codex_model_alias(alias: &str) -> Option<String> {
    let encoded = alias.strip_prefix(CODEX_RELAY_ALIAS_PREFIX)?;
    let decoded = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let model_id = String::from_utf8(decoded).ok()?;
    valid_model_id(&model_id).then_some(model_id)
}

pub(crate) fn codex_model_uses_public_id(model: &str, has_native_account_route: bool) -> bool {
    has_native_account_route
        || (!model.contains('/') && crate::model_id_key(model).starts_with("gpt-"))
}

pub fn codex_model_is_picker_eligible(model: &str) -> bool {
    codex_model_is_picker_eligible_for(model, true)
}

/// Picker eligibility with the operator policy for internal downgrade ids.
/// Media and transport exclusions stay in place when that policy is off.
pub fn codex_model_is_picker_eligible_for(model: &str, block_degraded_routes: bool) -> bool {
    if !valid_model_id(model) {
        return false;
    }
    if block_degraded_routes && super::order::is_degraded_route_model(model) {
        return false;
    }
    let model_id = crate::model_id_key(model);
    ![
        "image",
        "audio",
        "realtime",
        "embedding",
        "moderation",
        "transcri",
        "whisper",
        "dall-e",
        "sora",
        "-tts",
    ]
    .iter()
    .any(|marker| model_id.contains(marker))
}

fn numbered_gpt_suffix(leaf: &str) -> Option<&str> {
    leaf.get(..4)
        .filter(|prefix| prefix.eq_ignore_ascii_case("gpt-"))
        .and_then(|_| leaf.get(4..))
        .filter(|suffix| suffix.as_bytes().first().is_some_and(u8::is_ascii_digit))
}

/// Some account cards use the slug itself or drop the product prefix.
/// Only expand those mechanical variants of the exact, unqualified ID.
pub(crate) fn codex_picker_title(model: &str, title: &str) -> String {
    if let Some(suffix) = numbered_gpt_suffix(model)
        && !model.contains('/')
        && (title.eq_ignore_ascii_case(model)
            || title.eq_ignore_ascii_case(suffix)
            || title.eq_ignore_ascii_case(&suffix.replace('-', " ")))
    {
        return codex_model_display_name(model);
    }
    title.to_owned()
}

pub fn codex_model_display_name(model: &str) -> String {
    let leaf = super::order::model_leaf(model);
    let numbered = numbered_gpt_suffix(leaf);
    let leaf = numbered.unwrap_or(leaf);
    let mut display_name = String::new();
    let mut previous_was_number = false;
    for model_part in leaf.split(['-', '_']).filter(|part| !part.is_empty()) {
        let number = model_part.bytes().all(|byte| byte.is_ascii_digit());
        if !display_name.is_empty() {
            display_name.push(if number && previous_was_number {
                '.'
            } else {
                ' '
            });
        }
        display_name.push_str(&display_word(model_part));
        previous_was_number = number;
    }
    if numbered.is_some() {
        format!("GPT-{display_name}")
    } else if display_name.is_empty() {
        model.to_string()
    } else {
        display_name
    }
}

#[cfg(test)]
mod tests;
