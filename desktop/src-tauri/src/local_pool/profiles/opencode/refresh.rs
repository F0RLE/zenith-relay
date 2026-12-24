use super::*;

pub(super) fn owns_connection(
    config: &Map<String, Value>,
    base_url: &str,
    secret: &str,
    application_pool: bool,
) -> bool {
    let Some(providers) = config.get(PROVIDERS_KEY).and_then(Value::as_object) else {
        return false;
    };
    let mut found = false;
    for (protocol, provider_id, package) in protocols::GROUPS {
        let Some(provider) = providers.get(provider_id) else {
            continue;
        };
        found = true;
        let Ok(protocol_base_url) = protocols::base_url(base_url, protocol) else {
            return false;
        };
        let websocket = application_pool
            && protocol == WireApi::Responses
            && provider["package"] == protocols::WS_PACKAGE
            && provider["settings"]["transport"] == "websocket";
        if (!websocket && provider.get("package").and_then(Value::as_str) != Some(package))
            || provider
                .pointer("/settings/baseURL")
                .and_then(Value::as_str)
                != Some(&protocol_base_url)
            || provider.pointer("/settings/apiKey").and_then(Value::as_str) != Some(secret)
        {
            return false;
        }
    }
    found
}

pub(in crate::local_pool) async fn refresh_active_opencode_catalog(
    state: &DesktopState,
) -> Result<(), LocalPoolError> {
    let path = default_opencode_config_path();
    if !backup_path(state).exists() && !missing_marker_path(state).exists() {
        return Ok(());
    }
    let Some(original) = read_config_bytes(&path)? else {
        return Ok(());
    };
    let mut config = parse_config_document(&original)?;
    if !config
        .get(PROVIDERS_KEY)
        .and_then(Value::as_object)
        .is_some_and(|providers| {
            providers
                .keys()
                .any(|provider_id| protocols::managed_id(provider_id))
        })
    {
        return Ok(());
    }
    let (keys, sources, base_url, transport) = {
        let store = state.store()?;
        (
            store
                .keys()
                .iter()
                .filter(|key| key.system)
                .cloned()
                .collect::<Vec<_>>(),
            store.sources().to_vec(),
            store.gateway().client_base_url(),
            store.gateway().opencode_transport,
        )
    };
    let mut updated = false;
    let mut model_order = Vec::new();
    for key in keys {
        let application_pool = key.id == Application::Opencode.pool_key_id();
        if let Some(secret) = secret_store::load(&key.secret_ref)?
            && owns_connection(&config, &base_url, &secret, application_pool)
        {
            let Some(runtime) = state.gateway.runtime().await else {
                return Ok(());
            };
            let models = super::super::streaming_pool_models(state, runtime, &key, &secret).await?;
            model_order = protocols::apply(
                &mut config,
                &base_url,
                &secret,
                &models,
                application_pool.then_some(transport),
            )?;
            updated = true;
            break;
        }
    }
    if !updated {
        for source in sources.iter().filter(|s| s.enabled && !s.expiring_grant()) {
            let Some(secret) = secret_store::load(&source.secret_ref)? else {
                continue;
            };
            if owns_connection(&config, &source.base_url, &secret, false) {
                let metadata = state.model_metadata_catalog();
                model_order =
                    protocols::apply_source(&mut config, source, &secret, &metadata, false)?;
                updated = true;
                break;
            }
        }
    }
    // A newer login or external edit owns the file once its endpoint or key changes.
    if updated && read_config_bytes(&path)?.as_deref() == Some(original.as_slice()) {
        update_config(state, &path, Some(&original), &config, &model_order, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_requires_every_managed_group_to_keep_its_endpoint_and_credential() {
        let base = "http://127.0.0.1:14998/v1";
        let mut config = Map::new();
        protocols::apply(&mut config, base, "synthetic", &[], None).unwrap();
        config.get_mut(PROVIDERS_KEY).unwrap()["zenith-relay-gemini"] =
            protocols::provider(base, "synthetic", &[], WireApi::Gemini).unwrap();
        assert!(owns_connection(&config, base, "synthetic", true));
        for pointer in ["/package", "/settings/apiKey", "/settings/baseURL"] {
            let mut changed = config.clone();
            let group = &mut changed.get_mut(PROVIDERS_KEY).unwrap()["zenith-relay-gemini"];
            *group.pointer_mut(pointer).unwrap() = "changed".into();
            assert!(
                !owns_connection(&changed, base, "synthetic", true),
                "{pointer}"
            );
        }
        assert!(!owns_connection(
            &config,
            "http://127.0.0.1:14999/v1",
            "synthetic",
            true
        ));
    }

    #[test]
    fn refresh_does_not_adopt_legacy_connections() {
        let config = json!({"provider":{
            "zenith-relay":{
                "npm":"@ai-sdk/openai",
                "options":{"baseURL":"http://127.0.0.1:14998/v1","apiKey":"synthetic"}
            }
        }});
        assert!(!owns_connection(
            config.as_object().unwrap(),
            "http://127.0.0.1:14998/v1",
            "synthetic",
            true
        ));
    }
}
