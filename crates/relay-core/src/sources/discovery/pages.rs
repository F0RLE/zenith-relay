use super::fetch::{CatalogModel, parse_upstream_models};
use super::{
    ModelEndpointCapability, SourceConnector, SourceProtocolBinding, SourceReadHints,
    catalog_capabilities,
};
use crate::catalog::MAX_MODEL_CATALOG_BYTES;
use crate::error_codes;
use crate::failure_policy::limits::limit_category;
use crate::scheduler::refresh::http::{HttpClass, HttpPermit, ManagementHttpScope};
use crate::transport::{collect_limited, read_error_body};
use crate::{Error, Result, UpstreamProtocol};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const MAX_CATALOG_PAGES: usize = 128;
// One complete inventory plus an equal budget for overlap and filtered
// records. Bound expansion into price schedules and per-wire observations
// before allocating them, not just the final number of distinct IDs.
const MAX_RAW_ROWS: usize = 2 * crate::MAX_MODEL_LIST_LEN;
const MAX_CURSOR_BYTES: usize = 8 * 1024;
pub(super) const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct BindingCatalog {
    pub(super) models: Vec<CatalogModel>,
    pub(super) capabilities: Vec<ModelEndpointCapability>,
    pub(super) resolved_connector: Option<SourceConnector>,
}

pub(super) async fn read_binding_catalog(
    client: &reqwest::Client,
    source: &SourceConnector,
    binding: &SourceProtocolBinding,
    hints: &SourceReadHints,
    scope: &ManagementHttpScope,
) -> Result<BindingCatalog> {
    tokio::time::timeout(
        CATALOG_TIMEOUT,
        read_pages(client, source, binding, hints, scope),
    )
    .await
    .map_err(|_| Error::ManagementHttpUnavailable)?
}

/// A catalog read has no generation outcome. Keep only a recognized reason
/// from the provider's error envelope; never persist the body or retry the read.
async fn catalog_refusal(reply: reqwest::Response) -> Error {
    let status = reply.status().as_u16();
    if matches!(status, 429 | 500 | 503)
        && let Some(body) = read_error_body(reply).await
        && let Some(error) = body.get("error").filter(|v| v.is_object())
    {
        let category = match status {
            429 => limit_category(&body),
            500 if error["type"] == "timeout_error" => Some(error_codes::MODELS_TIMEOUT),
            503 if error["code"] == "server_is_overloaded"
                || error["type"] == "overloaded_error" =>
            {
                Some(error_codes::UPSTREAM_OVERLOADED)
            }
            _ => None,
        };
        if let Some(category) = category {
            return Error::CatalogRefusal { status, category };
        }
    }
    Error::UpstreamStatus(status)
}

async fn read_pages(
    client: &reqwest::Client,
    source: &SourceConnector,
    binding: &SourceProtocolBinding,
    hints: &SourceReadHints,
    scope: &ManagementHttpScope,
) -> Result<BindingCatalog> {
    let protocol = binding.upstream_protocol();
    let mut endpoint = source.models_endpoint_for_binding(binding).clone();
    let mut resolved_connector = None;
    let mut cursors = HashSet::new();
    let mut body_bytes = 0;
    let mut remaining_rows = MAX_RAW_ROWS;
    let mut models = Vec::new();
    let mut capabilities = Vec::new();
    for page in 0..MAX_CATALOG_PAGES {
        let (mut response, first_permit) = send_catalog_request(
            client,
            resolved_connector.as_ref().unwrap_or(source),
            binding,
            endpoint,
            hints,
            scope,
        )
        .await?;
        let mut permit = Some(first_permit);
        if page == 0
            && response.status() == reqwest::StatusCode::NOT_FOUND
            && let Some(v1_connector) = source.with_appended_v1(protocol)
        {
            drop(permit.take());
            let endpoint = v1_connector.models_endpoint_for_binding(binding).clone();
            if let Ok((candidate, candidate_permit)) =
                send_catalog_request(client, &v1_connector, binding, endpoint, hints, scope).await
                && candidate.status().is_success()
            {
                resolved_connector = Some(v1_connector);
                response = candidate;
                permit = Some(candidate_permit);
            }
        }
        if !response.status().is_success() {
            return Err(catalog_refusal(response).await);
        }
        let bytes = collect_limited(response, MAX_MODEL_CATALOG_BYTES - body_bytes).await?;
        body_bytes += bytes.len();
        drop(permit);
        if let Some(rpc) = source.rpc() {
            let catalog = rpc.models(&bytes).map_err(Error::InvalidUpstreamResponse)?;
            return Ok(BindingCatalog {
                models: catalog.ids.into_iter().map(|id| (id, None)).collect(),
                capabilities: catalog.capabilities,
                resolved_connector: None,
            });
        }
        let mut payload: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::InvalidUpstreamResponse("upstream model response is invalid"))?;
        for key in ["data", "models", "publisherModels"] {
            let count = payload[key].as_array().map_or(0, Vec::len);
            remaining_rows = remaining_rows
                .checked_sub(count)
                .ok_or(Error::UpstreamBodyTooLarge)?;
        }
        // Pagination and the raw-row budget apply even to a fully hidden page.
        let next = next_cursor(protocol, &payload)?
            .map(|(parameter, cursor)| (parameter, cursor.to_owned()));
        if source.partner() == Some(crate::providers::partner::Provider::Copilot) {
            for key in ["data", "models"] {
                if let Some(rows) = payload.get_mut(key).and_then(Value::as_array_mut) {
                    rows.retain(crate::providers::partner::visible_chat_model);
                }
            }
        }
        let now = crate::unix_time_ms();
        let router =
            super::routers::for_binding(&source.base_url, protocol.wire_api(), &mut payload, now)?;
        let page_models = if crate::providers::vertex::is_root(source.base_url.as_str()) {
            crate::providers::vertex::garden_models(source.base_url.as_str(), &payload)
                .map(|ids| ids.into_iter().map(|id| (id, None)).collect())
        } else {
            parse_upstream_models(protocol, &payload)
        }
        .ok_or(Error::InvalidUpstreamResponse(
            "upstream model response is invalid",
        ))?;
        models.extend(page_models);
        capabilities.extend(catalog_capabilities(&payload, now));
        capabilities.extend(router);
        let Some((parameter, cursor)) = next else {
            return Ok(BindingCatalog {
                models,
                capabilities,
                resolved_connector,
            });
        };
        if cursor.len() > MAX_CURSOR_BYTES || !cursors.insert(cursor.to_owned()) {
            return Err(Error::InvalidUpstreamResponse(
                "upstream model pagination is invalid",
            ));
        }
        if body_bytes == MAX_MODEL_CATALOG_BYTES {
            return Err(Error::UpstreamBodyTooLarge);
        }
        // Provider cursors are opaque query values, never URLs. Rebuild from
        // the same configured endpoint to retain its origin and other parameters.
        endpoint = resolved_connector
            .as_ref()
            .unwrap_or(source)
            .models_endpoint_for_binding(binding)
            .clone();
        let parameters = endpoint
            .query_pairs()
            .filter(|(key, _)| key.as_ref() != parameter)
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        endpoint.set_query(None);
        endpoint
            .query_pairs_mut()
            .extend_pairs(parameters)
            .append_pair(parameter, &cursor);
    }
    Err(Error::InvalidUpstreamResponse(
        "upstream model pagination exceeds its page limit",
    ))
}

async fn send_catalog_request(
    client: &reqwest::Client,
    connector: &SourceConnector,
    binding: &SourceProtocolBinding,
    endpoint: url::Url,
    hints: &SourceReadHints,
    scope: &ManagementHttpScope,
) -> Result<(reqwest::Response, HttpPermit)> {
    let request = connector.model_catalog_request(client, binding, endpoint);
    let (response, permit) = scope
        .send(client, request, HttpClass::Ordinary)
        .await
        .map_err(|_| Error::ManagementHttpUnavailable)?;
    hints.observe(response.headers());
    Ok((response, permit))
}

fn next_cursor(
    protocol: UpstreamProtocol,
    payload: &Value,
) -> Result<Option<(&'static str, &str)>> {
    let invalid = || Error::InvalidUpstreamResponse("upstream model pagination is invalid");
    let more = match payload.get("has_more") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(more)) => Some(*more),
        _ => return Err(invalid()),
    };
    let page_token = match payload.get("nextPageToken") {
        None | Some(Value::Null) => None,
        Some(Value::String(token)) => (!token.is_empty()).then_some(token.as_str()),
        _ => return Err(invalid()),
    };
    match protocol {
        UpstreamProtocol::Messages if page_token.is_none() => {
            if more == Some(false) {
                return Ok(None);
            }
            let last_id = match payload.get("last_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(id)) => (!id.is_empty()).then_some(id.as_str()),
                _ => return Err(invalid()),
            };
            if more == Some(true) && last_id.is_none() {
                return Err(invalid());
            }
            let nonempty = payload
                .get("data")
                .or_else(|| payload.get("models"))
                .and_then(Value::as_array)
                .is_some_and(|rows| !rows.is_empty());
            Ok(last_id
                .filter(|_| more == Some(true) || nonempty)
                .map(|id| ("after_id", id)))
        }
        UpstreamProtocol::GeminiGenerateContent | UpstreamProtocol::GeminiInteractions
            if more != Some(true) =>
        {
            Ok(page_token.map(|token| ("pageToken", token)))
        }
        _ if more != Some(true) && page_token.is_none() => Ok(None),
        _ => Err(Error::InvalidUpstreamResponse(
            "upstream model pagination is unsupported",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_cursor_preserves_the_sdk_optional_has_more_contract() {
        for more in [
            None,
            Some(Value::Null),
            Some(json!(true)),
            Some(json!(false)),
        ] {
            let expected =
                (more.as_ref() != Some(&json!(false))).then_some(("after_id", "opaque & next"));
            for field in ["data", "models"] {
                let mut payload = json!({"last_id": "opaque & next"});
                payload[field] = json!([{"id": "synthetic"}]);
                if let Some(more) = &more {
                    payload["has_more"] = more.clone();
                }
                assert_eq!(
                    next_cursor(UpstreamProtocol::Messages, &payload).unwrap(),
                    expected
                );
            }
        }
    }
}
