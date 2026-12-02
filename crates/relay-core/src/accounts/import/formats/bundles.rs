use super::super::*;
use super::{Cow, ImportProxySource, InputEntry, ParsedEntries};
use crate::accounts::{BundleRouteGroup, transfer_routes::route_bindings};

pub(super) fn is_zenith_bundle(bundle_object: &Map<String, Value>) -> bool {
    bundle_object
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|format| format.eq_ignore_ascii_case("zenith"))
}

pub(super) fn parse_zenith_bundle(
    bundle_object: &Map<String, Value>,
) -> Result<ParsedEntries<'_>, ImportError> {
    let version = bundle_object
        .get("version")
        .and_then(bundle_version)
        .ok_or_else(|| {
            ImportError::new(
                ImportErrorCode::MalformedJson,
                "Zenith account bundle version is missing",
            )
        })?;
    if !matches!(version, 1 | 2) {
        return Err(ImportError::new(
            ImportErrorCode::UnsupportedBundleVersion,
            "Zenith account bundle version is unsupported",
        ));
    }
    let accounts = bundle_object
        .get("accounts")
        .and_then(Value::as_array)
        .filter(|accounts| !accounts.is_empty())
        .ok_or_else(|| {
            ImportError::new(
                ImportErrorCode::MalformedJson,
                "Zenith account bundle has no account list",
            )
        })?;
    check_item_count(accounts.len())?;
    let mut entries = account_entries(accounts);
    if let Some(value) = bundle_object.get("routes") {
        let invalid = || {
            ImportError::new(
                ImportErrorCode::MalformedJson,
                "Zenith account route bindings are invalid",
            )
        };
        let groups = Vec::<BundleRouteGroup>::deserialize(value).map_err(|_| invalid())?;
        let bindings = route_bindings(&groups, entries.len()).ok_or_else(invalid)?;
        for (entry, binding) in entries.iter_mut().zip(bindings) {
            entry.bundle_route = binding;
        }
    }
    let invalid_proxy = || {
        ImportError::new(
            ImportErrorCode::MalformedJson,
            "Zenith proxy binding is invalid",
        )
    };
    let mut proxies = Vec::new();
    if version == 2 {
        let table = bundle_object
            .get("proxies")
            .and_then(Value::as_array)
            .ok_or_else(invalid_proxy)?;
        if table.is_empty() || table.len() > accounts.len() {
            return Err(invalid_proxy());
        }
        for value in table {
            let url = crate::normalize_proxy_url(value.as_str().ok_or_else(invalid_proxy)?)
                .map_err(|_| invalid_proxy())?;
            proxies.push(url::Url::parse(&url).map_err(|_| invalid_proxy())?);
        }
    }
    for (entry, account) in entries.iter_mut().zip(accounts) {
        if let Some(reference) = account.get("proxyIndex") {
            let proxy = reference
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| proxies.get(i))
                .ok_or_else(invalid_proxy)?;
            entry.proxy = ImportProxySource::Zenith(proxy.clone());
        }
    }
    let description = match bundle_object.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(description)) => normalize_account_export_description(Some(description))
            .map_err(|_| {
                ImportError::new(
                    ImportErrorCode::MalformedJson,
                    "Zenith account bundle description is invalid",
                )
            })?
            .map(str::to_string),
        Some(_) => {
            return Err(ImportError::new(
                ImportErrorCode::MalformedJson,
                "Zenith account bundle description is invalid",
            ));
        }
    };
    let format = if version == 1 {
        ImportFormat::ZenithV1
    } else {
        ImportFormat::ZenithV2
    };
    Ok(ParsedEntries {
        description,
        ..ParsedEntries::new(format, entries)
    })
}

pub(super) fn is_portable_bundle(bundle_object: &Map<String, Value>) -> bool {
    if is_sub2api_payload(bundle_object) {
        return true;
    }
    let Some(accounts) = bundle_object.get("accounts").and_then(Value::as_array) else {
        return false;
    };
    bundle_object
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("portable_account_bundle"))
        || accounts.iter().any(|account| {
            account
                .as_object()
                .is_some_and(|account| account.get("credentials").is_some_and(Value::is_object))
        })
}

pub(super) fn wrapped_sub2api_payload(
    bundle_object: &Map<String, Value>,
) -> Option<&Map<String, Value>> {
    let data = bundle_object.get("data").and_then(Value::as_object)?;
    is_sub2api_payload(data).then_some(data)
}

fn is_sub2api_payload(object: &Map<String, Value>) -> bool {
    match object.get("type") {
        Some(Value::String(kind)) if is_sub2api_bundle_type(kind) => true,
        None | Some(Value::Null) => has_sub2api_export_header(object),
        Some(Value::String(kind)) if kind.trim().is_empty() => has_sub2api_export_header(object),
        _ => false,
    }
}

fn has_sub2api_export_header(object: &Map<String, Value>) -> bool {
    object
        .get("exported_at")
        .and_then(Value::as_str)
        .is_some_and(|time| !time.trim().is_empty())
        && object.get("proxies").is_some_and(Value::is_array)
        && object.contains_key("accounts")
}

pub(super) fn parse_portable_bundle(
    bundle_object: &Map<String, Value>,
) -> Result<ParsedEntries<'_>, ImportError> {
    let version = match bundle_object.get("version") {
        None | Some(Value::Null) => Some(1),
        Some(value) => bundle_version(value),
    };
    if version != Some(1) && !(version == Some(0) && is_sub2api_payload(bundle_object)) {
        return Err(ImportError::new(
            ImportErrorCode::UnsupportedBundleVersion,
            "portable account bundle version is unsupported",
        ));
    }
    account_container(
        bundle_object,
        ImportFormat::PortableAccountBundleV1,
        "portable account bundle has no account list",
    )
}

pub(super) fn parse_account_container(
    bundle_object: &Map<String, Value>,
) -> Result<ParsedEntries<'_>, ImportError> {
    account_container(
        bundle_object,
        ImportFormat::JsonArray,
        "account container has no account list",
    )
}

pub(super) fn parse_nine_router_backup(
    connections: &Value,
) -> Result<ParsedEntries<'_>, ImportError> {
    let accounts = connections
        .as_array()
        .filter(|accounts| !accounts.is_empty())
        .ok_or_else(|| {
            ImportError::new(
                ImportErrorCode::MalformedJson,
                "9Router backup has no provider connections",
            )
        })?;
    check_item_count(accounts.len())?;
    Ok(ParsedEntries::new(
        ImportFormat::NineRouterBackup,
        account_entries(accounts),
    ))
}

fn is_sub2api_bundle_type(kind: &str) -> bool {
    kind.eq_ignore_ascii_case("sub2api-data") || kind.eq_ignore_ascii_case("sub2api-bundle")
}

fn account_container<'a>(
    bundle_object: &'a Map<String, Value>,
    format: ImportFormat,
    missing_accounts: &'static str,
) -> Result<ParsedEntries<'a>, ImportError> {
    let accounts = bundle_object
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or_else(|| ImportError::new(ImportErrorCode::MalformedJson, missing_accounts))?;
    check_item_count(accounts.len())?;
    let proxy_count = bundle_object
        .get("proxies")
        .map(container_count)
        .unwrap_or(0);
    let warnings = (proxy_count > 0)
        .then(|| ImportWarning::count(ImportWarningCode::ProxiesIgnored, proxy_count))
        .into_iter()
        .collect();
    Ok(ParsedEntries {
        warnings,
        ..ParsedEntries::new(format, account_entries(accounts))
    })
}

fn account_entries(accounts: &[Value]) -> Vec<InputEntry<'_>> {
    accounts
        .iter()
        .enumerate()
        .map(|(ordinal, account_value)| InputEntry {
            ordinal,
            import_value: Some(Cow::Borrowed(account_value)),
            ..Default::default()
        })
        .collect()
}

fn bundle_version(version_value: &Value) -> Option<u64> {
    version_value
        .as_u64()
        .or_else(|| version_value.as_str()?.trim().parse().ok())
}

fn container_count(container_value: &Value) -> usize {
    match container_value {
        Value::Array(container_values) => container_values.len(),
        Value::Object(container_values) => container_values.len(),
        Value::Null => 0,
        _ => 1,
    }
}
