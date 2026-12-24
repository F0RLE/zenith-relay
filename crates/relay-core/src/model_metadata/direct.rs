//! Public host catalogs, not endpoints to call or account inventories.
use super::{MAX_RECORDS, details, order::normalize, reference::provider_scoped_id};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Records = BTreeMap<String, (u64, Value)>;

pub(super) fn valid(provider: &str, payload: &Value) -> bool {
    let Some(rows) = payload["data"].as_array() else {
        return false;
    };
    let mut ids = BTreeSet::new();
    !rows.is_empty()
        && rows.len() <= MAX_RECORDS
        && rows.iter().all(|row| {
            let Some(id) = row["id"].as_str() else {
                return false;
            };
            let scoped = provider_scoped_id(provider, id);
            row["object"] == "model"
                && crate::is_valid_model_token(id)
                && crate::is_valid_model_token(&scoped)
                && ids.insert(normalize(&scoped))
                && match provider {
                    "vercel" => {
                        row["type"].as_str().is_some_and(|s| !s.is_empty())
                            && row["modalities"].is_object()
                            && (row["tags"].is_null() || row["tags"].is_array())
                            && (row["reasoning_options"].is_null()
                                || row["reasoning_options"].is_array())
                    }
                    "cerebras" => {
                        row["limits"].is_object()
                            && row["capabilities"].is_object()
                            && row["capabilities"]["tools"].is_boolean()
                            && row["capabilities"]["reasoning"].is_boolean()
                    }
                    _ => false,
                }
        })
}

pub(super) fn project(vercel: Option<Value>, cerebras: Option<Value>) -> Records {
    let mut records = Records::new();
    for (provider, priority, payload) in [("vercel", 5, vercel), ("cerebras", 6, cerebras)] {
        let Some(payload) = payload else { continue };
        for row in payload["data"].as_array().expect("validated public feed") {
            let id = provider_scoped_id(provider, row["id"].as_str().expect("validated id"));
            let mut out = json!({});
            for key in ["name", "description", "knowledge"] {
                if let Some(text) = details::text(&row[key]) {
                    out[key] = text.into();
                }
            }
            if provider == "vercel" {
                project_vercel(row, &mut out);
            } else {
                project_cerebras(row, &mut out);
            }
            records.insert(normalize(&id), (priority, out));
        }
    }
    records
}

fn limits(out: &mut Value, context: &Value, output: &Value) {
    let context = context.as_u64().filter(|n| *n > 0);
    if let Some(n) = context {
        out["limit"]["context"] = n.into();
    }
    if let Some(n) = output
        .as_u64()
        .filter(|n| *n > 0 && context.is_none_or(|c| *n <= c))
    {
        out["limit"]["output"] = n.into();
    }
}

fn project_vercel(row: &Value, out: &mut Value) {
    out["model_type"] = match row["type"].as_str() {
        Some("language") => "chat".into(),
        _ => row["type"].clone(),
    };
    limits(out, &row["context_window"], &row["max_tokens"]);
    for side in ["input", "output"] {
        let values = details::list(&row["modalities"][side]);
        if !values.is_empty() {
            out["modalities"][side] = json!(values);
        }
    }
    // Tags are positive evidence only. In particular, "fast" is not a
    // tier declaration and a missing tag is not an explicit denial.
    for tag in details::list(&row["tags"]) {
        let field = match tag.as_str() {
            "tool-use" => "tool_call",
            "structured-output" => "structured_output",
            "open-weights" => "open_weights",
            "web-search" => "web_search",
            "audio-input" => "audio_input",
            "video-input" => "video_input",
            "reasoning" => "reasoning",
            "implicit-caching" | "explicit-caching" => "prompt_caching",
            _ => continue,
        };
        out[field] = true.into();
    }
    if let Some(value) = row["temperature"].as_bool() {
        out["temperature"] = value.into();
    }
    let mut options = Vec::new();
    for option in row["reasoning_options"].as_array().into_iter().flatten() {
        match option["type"].as_str() {
            Some("effort") => {
                let values = details::list(&option["values"]);
                if !values.is_empty() {
                    options.push(json!({"type":"effort", "values":values}));
                }
            }
            Some("toggle") => options.push(json!({"type":"toggle"})),
            Some("budget_tokens" | "budgetTokens") => {
                let parsed = super::reasoning::parse_reasoning_object(Some(option));
                let mut budget = json!({"type":"budget_tokens"});
                for (field, value) in ["min", "max", "default"].into_iter().zip(parsed.budget) {
                    if let Some(n) = value {
                        budget[field] = n.into();
                    }
                }
                options.push(budget);
            }
            _ => {}
        }
    }
    if !options.is_empty() {
        out["reasoning_options"] = options.into();
        out["reasoning"] = true.into();
    }
}

fn project_cerebras(row: &Value, out: &mut Value) {
    let caps = &row["capabilities"];
    limits(
        out,
        &row["limits"]["max_context_length"],
        &row["limits"]["max_completion_tokens"],
    );
    for (key, field) in [
        ("tools", "tool_call"),
        ("structured_outputs", "structured_output"),
        ("reasoning", "reasoning"),
        ("parallel_tool_calls", "parallel_tool_call"),
        ("tool_choice", "tool_choice"),
        ("streaming", "streaming"),
    ] {
        if let Some(value) = caps[key].as_bool() {
            out[field] = value.into();
        }
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = row["supported_parameters"][key].as_bool() {
            out[key] = value.into();
        }
    }
    if row["deprecated"] == true {
        out["status"] = "deprecated".into();
    }
}
