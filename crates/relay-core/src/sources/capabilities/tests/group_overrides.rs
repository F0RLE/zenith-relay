use super::*;

#[test]
fn group_choice_applies_to_new_models_and_reset_restores_automatic_routes() {
    let catalog = crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
        r#"{"anthropic/claude-a":{},"anthropic/claude-b":{},"openai/gpt-a":{}}"#,
    )
    .unwrap();
    let base = "https://reseller.example.test/v1";
    let mut config = SourceProtocolConfig::automatic(base);
    let resolve = |config: &SourceProtocolConfig, ids: &[&str]| {
        let models = ids.iter().map(|&id| id.to_owned()).collect::<Vec<_>>();
        config
            .resolve_with_catalog(base, &models, &[], WireApi::Responses, Some(&catalog))
            .unwrap()
    };
    let ids = ["claude-a", "gpt-a", "claude-unlisted"];
    let automatic = resolve(&config, &ids);
    config
        .group_overrides
        .insert("anthropic".into(), WireApi::ChatCompletions);
    let restored: SourceProtocolConfig =
        serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
    let routes = resolve(
        &restored,
        &["claude-a", "claude-b", "gpt-a", "claude-unlisted"],
    );
    for model in ["claude-a", "claude-b"] {
        assert_eq!(
            upstreams(&routes, model),
            BTreeSet::from([WireApi::ChatCompletions])
        );
        assert!(routes.iter().any(|binding| {
            binding.adapter == SourceAdapter::MessagesToChatCompletions
                && binding.model_ids.iter().any(|id| id == model)
        }));
    }
    for id in ["gpt-a", "claude-unlisted"] {
        assert_eq!(upstreams(&routes, id), upstreams(&automatic, id));
    }
    assert!(restored.capabilities.is_empty());
    let models = ids.map(str::to_owned);
    assert!(
        restored
            .resolve(base, &models, &[], WireApi::Responses)
            .unwrap()
            .is_empty()
    );
    config.group_overrides.clear();
    assert_eq!(resolve(&config, &ids), automatic);
}

#[test]
fn forced_group_never_overrides_pin_exclusions_or_explicit_model_endpoints() {
    let catalog = reference_catalog();
    let model = "claude-test";
    let models = vec![model.to_owned()];
    use WireApi::{GeminiInteractions, Messages, Responses};
    let root = "https://source.test/v1";
    for (url, endpoints, selected, allowed) in [
        ("https://source.test/v1/messages", None, Responses, false),
        (root, Some(vec!["responses"]), Messages, false),
        (root, Some(vec!["messages"]), GeminiInteractions, false),
        (root, Some(vec!["responses", "messages"]), Responses, true),
    ] {
        let mut config = SourceProtocolConfig::automatic(url);
        config.group_overrides.insert("anthropic".into(), selected);
        config.merge_catalog(catalog_capabilities(
            &json!({"data":[{"id":model, "endpoints":endpoints}]}),
            1,
        ));
        let routes = config
            .resolve_with_catalog(url, &models, &[], Responses, Some(&catalog))
            .unwrap();
        assert_eq!(
            upstreams(&routes, model),
            allowed.then_some(selected).into_iter().collect()
        );
    }
}
