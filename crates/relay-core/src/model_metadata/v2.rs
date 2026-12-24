//! models.dev experimental v2. Project the provider map into Relay's merge
//! vocabulary, never copying URLs, SDK configuration, costs or request presets.
use super::details::{ApiDetails, CacheDetails, list, text};
use serde_json::{Map, Value, json};

pub(super) fn valid_model(id: &str, model: &Value) -> bool {
    let caps = &model["capabilities"];
    model["id"].as_str() == Some(id)
        && caps["tools"]["supported"].is_boolean()
        && caps["reasoning"]["supported"].is_boolean()
        && model["api"].as_object().is_some_and(|apis| {
            !apis.is_empty()
                && apis.len() <= 64
                && apis.iter().all(|(name, api)| {
                    !name.is_empty()
                        && name.len() <= 64
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        && api.is_object()
                })
        })
}

pub(super) fn project(mut providers: Value) -> Value {
    for provider in providers
        .as_object_mut()
        .expect("validated v2")
        .values_mut()
    {
        for model in provider["models"]
            .as_object_mut()
            .expect("validated models")
            .values_mut()
        {
            *model = project_model(model);
        }
    }
    providers
}

fn project_model(model: &mut Value) -> Value {
    let caps = &model["capabilities"];
    let mut out = Map::new();
    out.insert("tool_call".into(), caps["tools"]["supported"].clone());
    for key in [
        "structured_output",
        "temperature",
        "top_p",
        "top_k",
        "store",
        "stream_usage",
        "prompt_cache_key",
        "batch",
    ] {
        if let Some(flag) = caps[key].as_bool() {
            out.insert(key.into(), flag.into());
        }
    }
    if caps["service_tier"].is_array() {
        out.insert("service_tiers".into(), json!(list(&caps["service_tier"])));
    }
    // Keep only the explicitly understood values, never infer a service tier
    // from a mode name (other protocols use "fast" for different controls).
    let mut tiers = Vec::new();
    let mut modes = Vec::new();
    for mode in model["experimental"]["modes"]
        .as_object()
        .into_iter()
        .flat_map(|modes| modes.values())
    {
        if let Some(tier @ ("priority" | "ultrafast")) = mode["service_tier"]
            .as_str()
            .or_else(|| mode["body"]["service_tier"].as_str())
            && !tiers.contains(&tier)
        {
            tiers.push(tier);
        }
        if let Some(name @ ("standard" | "pro")) = mode["body"]["reasoning"]["mode"].as_str()
            && !modes.contains(&name)
        {
            modes.push(name);
        }
    }
    if !tiers.is_empty() && !out.contains_key("service_tiers") {
        out.insert("service_tiers".into(), json!(tiers));
    }
    if !modes.is_empty() {
        out.insert("reference_reasoning_modes".into(), json!(modes));
    }
    reasoning(&mut out, &caps["reasoning"]);
    cache(&mut out, &caps["cache"]);
    let apis: Vec<_> = model["api"]
        .as_object()
        .expect("validated APIs")
        .iter()
        .map(|(name, api)| api_details(name, api, caps))
        .collect();
    out.insert("reference_apis".into(), json!(apis));
    let mut modalities = Map::new();
    for side in ["input", "output"] {
        let formats = list(&model["modalities"][side]);
        if formats.is_empty() {
            continue;
        }
        let mut kinds = Vec::new();
        for format in &formats {
            let kind = match format.as_str() {
                "application/pdf" => "pdf",
                value => value.split_once('/').map_or(value, |(prefix, _)| prefix),
            };
            if matches!(kind, "text" | "image" | "audio" | "video" | "pdf")
                && !kinds.contains(&kind)
            {
                kinds.push(kind);
            }
        }
        if !kinds.is_empty() {
            modalities.insert(side.into(), json!(kinds));
        }
        out.insert(format!("{side}_formats"), json!(formats));
    }
    if !modalities.is_empty() {
        out.insert("modalities".into(), modalities.into());
    }
    let fields = model.as_object_mut().expect("validated model");
    for key in [
        "id",
        "name",
        "description",
        "family",
        "open_weights",
        "knowledge",
        "release_date",
        "last_updated",
        "deprecation_date",
        "status",
        "recommended_api",
    ] {
        if let Some(field) = fields.swap_remove(key) {
            out.insert(key.into(), field);
        }
    }
    if let Some(kind) = fields.swap_remove("type").filter(Value::is_string) {
        out.insert("model_type".into(), kind);
    }
    if let Some(limits) = fields.get("limit").and_then(Value::as_object) {
        let mut known = Map::new();
        for key in ["context", "input", "output"] {
            if let Some(n) = limits.get(key).and_then(Value::as_u64).filter(|n| *n > 0) {
                known.insert(key.into(), n.into());
            }
        }
        if !known.is_empty() {
            out.insert("limit".into(), known.into());
        }
    }
    if let Some(canonical) = fields
        .get("canonical_id")
        .and_then(Value::as_str)
        .filter(|id| crate::is_valid_model_token(id))
    {
        out.insert("canonical_model_id".into(), json!(canonical));
    }
    Value::Object(out)
}

fn reasoning(out: &mut Map<String, Value>, reasoning: &Value) {
    let enabled = reasoning["supported"].as_bool() == Some(true);
    out.insert("reasoning".into(), enabled.into());
    if !enabled {
        return;
    }
    let mut options = Vec::new();
    let default = &reasoning["default"];
    let default_kind = default["type"].as_str();
    if reasoning["toggle"] == true {
        options.push(json!({"type":"toggle"}));
        if default_kind == Some("toggle") && default["value"].is_boolean() {
            out.insert("reasoning_default_enabled".into(), default["value"].clone());
        }
    }
    if reasoning["effort"].is_array() {
        options.push(json!({"type":"effort", "values":list(&reasoning["effort"])}));
        if default_kind == Some("effort") && default["value"].is_string() {
            out.insert("default_reasoning_effort".into(), default["value"].clone());
        }
    }
    if let Some(budget) = reasoning["budget"].as_object() {
        let mut option = json!({"type":"budget_tokens"});
        for key in ["min", "max"] {
            if let Some(value) = budget.get(key).and_then(Value::as_u64) {
                option[key] = value.into();
            }
        }
        if default_kind == Some("budget") && default["value"].is_u64() {
            option["default"] = default["value"].clone();
        }
        options.push(option);
    }
    if !options.is_empty() {
        out.insert("reasoning_options".into(), Value::Array(options));
    }
}

fn cache(out: &mut Map<String, Value>, cache: &Value) {
    if cache == false {
        out.insert("prompt_caching".into(), false.into());
        return;
    }
    let mut modes = Vec::new();
    for kind in ["implicit", "explicit"] {
        let mode = &cache[kind];
        if mode != true && !mode.is_object() {
            continue;
        }
        let mut ttl = list(&mode["ttl"]);
        ttl.retain(|duration| {
            ["ms", "s", "m", "h", "d"].iter().any(|unit| {
                duration
                    .strip_suffix(unit)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            })
        });
        let mut targets = list(&mode["targets"]);
        targets.retain(|s| matches!(s.as_str(), "tools" | "system" | "messages"));
        modes.push(CacheDetails {
            kind: kind.into(),
            min_tokens: mode["min_tokens"].as_u64(),
            max_breakpoints: mode["max_breakpoints"].as_u64().filter(|n| *n > 0),
            ttl,
            targets,
        });
    }
    if !modes.is_empty() {
        out.insert("prompt_caching".into(), true.into());
        out.insert("reference_cache".into(), json!(modes));
    }
}

fn api_details(name: &str, api: &Value, model: &Value) -> ApiDetails {
    let caps = &api["capabilities"];
    let flag = |key: &str| caps[key].as_bool().or_else(|| model[key].as_bool());
    let tools = &caps["tools"];
    let options = |key: &str| tools[key].is_array().then(|| list(&tools[key]));
    let compatibility = &api["compatibility"];
    ApiDetails {
        protocol: name.into(),
        system_updates: flag("system_updates"),
        effort_updates: flag("effort_updates"),
        tool_strict: tools["strict"].as_bool(),
        tool_search: tools["search"].as_bool(),
        tool_async: tools["async"].as_bool(),
        tool_choice: options("choice"),
        tool_updates: options("updates"),
        tool_freeform: options("freeform"),
        reasoning_field: text(&compatibility["reasoning_field"]).filter(|s| {
            matches!(
                s.as_str(),
                "reasoning" | "reasoning_content" | "reasoning_text" | "reasoning_details"
            )
        }),
        max_tokens_field: text(&compatibility["max_tokens_field"])
            .filter(|s| matches!(s.as_str(), "max_tokens" | "max_completion_tokens")),
    }
}
