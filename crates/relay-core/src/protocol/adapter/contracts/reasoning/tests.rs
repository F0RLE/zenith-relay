use super::*;
use crate::model_metadata::ModelMetadataCatalog;
use crate::protocol::adapter::SourceAdapter;

#[test]
fn profile_maps_only_configured_levels_and_respects_explicit_output() {
    use crate::model_metadata::rules::RouteProfile;
    let rule: RouteProfile = serde_json::from_value(json!({
        "reasoning":"budget_tokens","budgets":{"high":12345},"levels":["high"]
    }))
    .unwrap();
    let model = ModelCapabilities {
        reasoning_method: Some(ReasoningMethod::BudgetTokens),
        ..Default::default()
    };
    for wire in [WireApi::Messages, WireApi::Gemini] {
        let caps = rule.for_wire(None, model.clone(), false, wire, false);
        let policy = ReasoningPolicy::new(wire, MessagesReasoningMode::Adaptive, Some(&caps));
        let mut fields = Map::new();
        policy.apply_effort(&mut fields, "high", false).unwrap();
        assert!(policy.apply_effort(&mut fields, "low", false).is_err());
        if wire == WireApi::Messages {
            assert_eq!(fields["thinking"]["budget_tokens"], 12345);
            fields.insert("max_tokens".into(), 12345.into());
            assert!(policy.apply_effort(&mut fields, "high", true).is_err());
        } else {
            assert_eq!(fields["thinkingConfig"]["thinkingBudget"], 12345);
        }
    }
    for (wire, official) in [(WireApi::Messages, true), (WireApi::Responses, false)] {
        let caps = rule.for_wire(None, model.clone(), false, wire, official);
        assert!(caps.effort_budgets.is_empty() || caps.reasoning == Some(false));
    }
}

#[test]
fn independent_controls_survive_reordering_and_do_not_convert_effort_to_tokens() {
    let mut options = vec![
        json!({"type":"toggle"}),
        json!({"type":"effort","values":["low","high"]}),
        json!({"type":"budget_tokens","min":1024,"max":4096}),
    ];
    for _ in 0..options.len() {
        options.rotate_left(1);
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!({"vendor/model":{"reasoning_options":options,"adaptive_thinking":true}})
                .to_string(),
        )
        .unwrap();
        let caps = catalog.capabilities_for("vendor/model");
        let policy = ReasoningPolicy::new(
            WireApi::Messages,
            MessagesReasoningMode::Adaptive,
            Some(&caps),
        );
        let mut fields = Map::new();
        policy.apply_effort(&mut fields, "high", false).unwrap();
        assert_eq!(fields["thinking"], json!({"type":"adaptive"}));
        assert_eq!(fields["output_config"]["effort"], "high");
        assert!(policy.apply_effort(&mut Map::new(), "max", false).is_err());
        fields.clear();
        policy.apply_budget(&mut fields, 2048, false).unwrap();
        assert_eq!(fields["thinking"]["budget_tokens"], 2048);
        assert!(fields.get("output_config").is_none());
        assert!(policy.apply_budget(&mut Map::new(), 4097, false).is_err());
        fields.clear();
        policy.apply_effort(&mut fields, "none", false).unwrap();
        assert_eq!(fields["thinking"]["type"], "disabled");
    }
}

#[test]
fn a_mandatory_model_does_not_accept_zero_budget_or_disable() {
    let mut caps = ModelCapabilities {
        reasoning: Some(true),
        reasoning_methods: vec![ReasoningMethod::Toggle, ReasoningMethod::BudgetTokens],
        reasoning_default_enabled: Some(true),
        ..Default::default()
    };
    for mandatory in [false, true] {
        caps.reasoning_mandatory = Some(mandatory);
        for (wire, request) in [
            (WireApi::Responses, json!({"reasoning":{"effort":"none"}})),
            (WireApi::Messages, json!({"thinking":{"type":"disabled"}})),
            (WireApi::ChatCompletions, json!({"reasoning_effort":"none"})),
            (
                WireApi::Gemini,
                json!({"generationConfig":{"thinkingConfig":{"thinkingBudget":0}}}),
            ),
        ] {
            assert_eq!(
                SourceAdapter::Native
                    .validate_model_controls(wire, &request, &caps)
                    .is_err(),
                mandatory
            );
            assert!(
                SourceAdapter::Native
                    .validate_model_controls(wire, &json!({}), &caps)
                    .is_ok()
            );
        }
        let policy =
            ReasoningPolicy::new(WireApi::Gemini, MessagesReasoningMode::Budget, Some(&caps));
        assert_eq!(
            policy.apply_budget(&mut Map::new(), 0, false).is_err(),
            mandatory
        );
        assert_eq!(
            policy.apply_effort(&mut Map::new(), "none", false).is_err(),
            mandatory
        );
        assert!(policy.apply_effort(&mut Map::new(), "high", false).is_err());
        assert!(policy.apply_budget(&mut Map::new(), 1234, false).is_ok());
    }
}
