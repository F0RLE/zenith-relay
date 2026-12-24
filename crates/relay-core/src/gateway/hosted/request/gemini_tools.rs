//! Portable Generate Content requests. Native thought/signature, cache
//! handles and continuation tokens belong exclusively to their issuer.
use super::{each, http_features::Extensions, nonempty_text, only};
use crate::{ProtocolFeature, is_ascii_token};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) fn portable(v: &Value) -> bool {
    v.get("cachedContent").is_none()
        && v.get("continuationToken").is_none()
        && v["generationConfig"].get("thinkingConfig").is_none()
        && v["generationConfig"].get("stopSequences").is_none()
        && v["contents"].as_array().is_some_and(|contents| {
            contents.iter().all(|c| {
                c["parts"].as_array().is_some_and(|parts| {
                    parts.iter().all(|part| {
                        part.get("thought").is_none() && part.get("thoughtSignature").is_none()
                    })
                })
            })
        })
}

fn name(function: &Value) -> Option<&str> {
    function["name"].as_str().filter(|s| is_ascii_token(s, 64))
}

pub(super) fn declarations(v: &Value, ext: &mut Extensions) -> Option<()> {
    let mut names = HashSet::new();
    each(&v["tools"], |group| {
        only(group, &["functionDeclarations"])?;
        each(&group["functionDeclarations"], |f| {
            only(f, &["name", "description", "parametersJsonSchema"])?;
            (names.insert(name(f)?)
                && f.get("description").is_none_or(Value::is_string)
                && f["parametersJsonSchema"]["type"] == "object")
                .then_some(())
        })
    })?;
    ext.required.insert(ProtocolFeature::FunctionTools);
    if let Some(config) = v.get("toolConfig") {
        only(config, &["functionCallingConfig"])?;
        let choice = &config["functionCallingConfig"];
        only(choice, &["mode", "allowedFunctionNames"])?;
        match (choice["mode"].as_str()?, choice.get("allowedFunctionNames")) {
            ("AUTO" | "NONE" | "ANY", None) => (),
            ("ANY", Some(allowed)) => {
                let [one] = allowed.as_array()?.as_slice() else {
                    return None;
                };
                names.contains(one.as_str()?).then_some(())?;
            }
            _ => return None,
        }
        ext.required.insert(ProtocolFeature::ToolChoice);
    }
    Some(())
}

/// Require explicit, unique IDs even for a single call. Never restore a
/// native turn based on a matching function name alone.
pub(super) fn history(v: &Value) -> Option<bool> {
    let mut seen = HashSet::new();
    let mut pending = HashMap::new();
    each(&v["contents"], |content| {
        only(content, &["role", "parts"])?;
        let model = match content.get("role") {
            None => false,
            Some(role) if role == "user" => false,
            Some(role) if role == "model" && pending.is_empty() => true,
            _ => return None,
        };
        each(&content["parts"], |part| {
            if let Some(text) = part.get("text") {
                only(part, &["text"])?;
                (model || pending.is_empty()).then_some(())?;
                return nonempty_text(text);
            }
            let field = if model {
                "functionCall"
            } else {
                "functionResponse"
            };
            only(part, &[field])?;
            let f = &part[field];
            let id = f["id"].as_str().filter(|s| is_ascii_token(s, 256))?;
            let name = name(f)?;
            if model {
                only(f, &["id", "name", "args"])?;
                f["args"].as_object()?;
                seen.insert(id).then_some(())?;
                pending.insert(id, name);
            } else {
                only(f, &["id", "name", "response"])?;
                f["response"].as_object()?;
                (pending.remove(id) == Some(name)).then_some(())?;
            }
            Some(())
        })?;
        (model || pending.is_empty()).then_some(())
    })?;
    pending.is_empty().then_some(!seen.is_empty())
}
