//! Reference-only facts. These do not travel with the hot-path route capabilities.
use super::{MAX_STRING_LENGTH, order};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ReferenceLink>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub benchmarks: Vec<Benchmark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecation_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub successor_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended_api: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apis: Vec<ApiDetails>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supported_endpoints: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supported_parameters: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub input_formats: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub output_formats: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cache: Vec<CacheDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_min_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer_use: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_search: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_input: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_input: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_input: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_structured_output: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_usage: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReferenceLink {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Benchmark {
    pub name: String,
    pub score: serde_json::Number,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

fn public_link(value: &Value) -> Option<String> {
    let raw = text(value)?;
    let url = url::Url::parse(&raw).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.into())
}

impl Benchmark {
    fn parse(row: &Value) -> Option<Self> {
        let score = row["score"].as_number()?;
        score.as_f64().filter(|value| value.is_finite())?;
        Some(Self {
            name: text(&row["name"])?,
            score: score.clone(),
            source: public_link(&row["source"])?,
            metric: text(&row["metric"]),
            date: text(&row["date"]).filter(|s| order::date_key(s).is_some()),
            dataset: text(&row["dataset"]),
            variant: text(&row["variant"]),
            harness: text(&row["harness"]),
            version: text(&row["version"]),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiDetails {
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_updates: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort_updates: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_strict: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_search: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_async: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_updates: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_freeform: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens_field: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheDetails {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_breakpoints: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ttl: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

pub(super) fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && s.len() <= MAX_STRING_LENGTH && !s.chars().any(char::is_control)
        })
        .map(str::to_owned)
}

pub(super) fn list(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for item in value
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
        .filter_map(text)
    {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

impl ModelDetails {
    pub(super) fn from_record(record: &Value) -> Option<Arc<Self>> {
        let date = |key: &str| text(&record[key]).filter(|s| order::date_key(s).is_some());
        let model = |key: &str| text(&record[key]).filter(|s| crate::is_valid_model_token(s));
        let endpoints = list(&record["supported_endpoints"]);
        let params = list(&record["supported_parameters"]);
        let apis: Vec<ApiDetails> = record["reference_apis"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(|api| ApiDetails::deserialize(api).ok())
            .collect();
        let result = Self {
            description: text(&record["description"]),
            license: text(&record["license"]),
            links: record["links"]
                .as_array()
                .into_iter()
                .flatten()
                .take(32)
                .filter_map(|row| {
                    Some(ReferenceLink {
                        url: public_link(&row["url"])?,
                        label: text(&row["label"]),
                        kind: text(&row["type"]),
                    })
                })
                .collect(),
            benchmarks: record["benchmarks"]
                .as_array()
                .into_iter()
                .flatten()
                .take(128)
                .filter_map(Benchmark::parse)
                .collect(),
            model_type: text(&record["model_type"]),
            deprecation_date: date("deprecation_date"),
            expiration_date: date("expiration_date"),
            successor_model: model("successor_model"),
            alias_target: model("alias_target"),
            recommended_api: text(&record["recommended_api"])
                .filter(|id| apis.iter().any(|api| &api.protocol == id)),
            apis,
            supported_endpoints: endpoints,
            response_format: (!params.is_empty())
                .then(|| params.iter().any(|p| p == "response_format")),
            supported_parameters: params,
            input_formats: list(&record["input_formats"]),
            output_formats: list(&record["output_formats"]),
            cache: record["reference_cache"]
                .as_array()
                .into_iter()
                .flatten()
                .take(2)
                .filter_map(|cache| CacheDetails::deserialize(cache).ok())
                .collect(),
            prompt_cache_min_tokens: record["prompt_cache_min_tokens"].as_u64(),
            prompt_cache_key: record["prompt_cache_key"].as_bool(),
            web_search: record["web_search"].as_bool(),
            computer_use: record["computer_use"].as_bool(),
            tool_search: record["tool_search"].as_bool(),
            pdf_input: record["pdf_input"].as_bool(),
            audio_input: record["audio_input"].as_bool(),
            video_input: record["video_input"].as_bool(),
            native_structured_output: record["native_structured_output"].as_bool(),
            top_p: record["top_p"].as_bool(),
            top_k: record["top_k"].as_bool(),
            batch: record["batch"].as_bool(),
            store: record["store"].as_bool(),
            stream_usage: record["stream_usage"].as_bool(),
        };
        (result != Self::default()).then(|| Arc::new(result))
    }
}
