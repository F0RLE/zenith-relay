use super::*;

#[test]
fn missing_metadata_stays_unknown_and_verified_prices_expire_independently() {
    let metadata = ModelMetadataCatalog::from_models_dev_json(
        r#"{"openai/gpt-fixture":{"modalities":{"input":["text","image"]},"limit":{"context":480000}}}"#,
    ).unwrap();
    let verified: PublicPricing = serde_json::from_value(json!({
        "official": {
            "gpt-fixture": {
                "input": "2", "cached": "0", "output": "3", "source": "https://provider.example/pricing",
                "expires_at_s": 100
            }
        }
    })).unwrap();
    let mut query = ModelQuery {
        model: "gpt-fixture".into(),
        scope: Scope::Api,
        source_id: None,
    };
    let current =
        serde_json::to_value(view(&query, Some(&metadata), None, &verified, 99_999)).unwrap();
    let capabilities = &current["metadata"]["capabilities"];
    assert_eq!(capabilities["inputModalities"], json!(["text", "image"]));
    assert_eq!(capabilities["outputModalities"], json!([]));
    assert_eq!(capabilities["contextLimit"], 480_000);
    assert!(capabilities["outputLimit"].is_null());
    assert!(current["metadata"].get("fieldProvenance").is_none());
    assert_eq!(current["official"]["cached"], "0.000000000000");
    assert_eq!(current["prices"], json!([]));
    let expired = view(&query, Some(&metadata), None, &verified, 100_000);
    assert!(expired.metadata.is_some() && expired.official.is_none());
    query.model = "unrelated".into();
    let missing = view(&query, Some(&metadata), None, &verified, 99_999);
    assert!(missing.metadata.is_none() && missing.official.is_none());
}

#[test]
fn reference_quotes_split_token_contexts_tiers_and_image_units() {
    let prices = PricingCatalog::from_litellm_payload(&json!({
        "gpt-fixture": {
            "litellm_provider": "openai",
            "input_cost_per_token": "0.000002", "output_cost_per_token": "0.000008",
            "cache_read_input_token_cost": "0", "input_cost_per_token_above_128k_tokens": "0.000003",
            "output_cost_per_token_above_200k_tokens": "0.000012",
            "input_cost_per_token_above_128k_tokens_flex": "0.000001"
        },
        "gpt-image-fixture": {
            "litellm_provider": "openai", "mode": "image_generation",
            "output_cost_per_image": "0.012", "input_cost_per_image_token": "0.000003"
        },
        "some-provider/other-fixture": {
            "litellm_provider": "some-provider", "input_cost_per_token": "0", "output_cost_per_token": "0"
        }
    }), None, Some(1), false).unwrap();
    let verified = PublicPricing::default();
    let mut query = ModelQuery {
        model: "gpt-fixture".into(),
        scope: Scope::Accounts,
        source_id: None,
    };
    let text = view(
        &query,
        None,
        Some(&prices),
        &verified,
        DEFAULT_CATALOG_MAX_AGE_MS + 1,
    );
    assert!(
        text.pricing_stale
            && text.metadata.is_none()
            && text.official.is_none()
            && text.image.is_none()
    );
    assert_eq!(
        text.prices
            .iter()
            .map(|p| (p.tier, p.above_input_tokens))
            .collect::<Vec<_>>(),
        [
            ("standard", 0),
            ("standard", 128_000),
            ("standard", 200_000),
            ("flex", 128_000)
        ]
    );
    assert_eq!(text.prices[0].rates.cache_read, Some(0));
    assert_eq!(text.prices[1].rates.input, Some(3_000_000));
    assert_eq!(text.prices[2].rates.input, Some(2_000_000));
    assert_eq!(text.prices[2].rates.output, Some(12_000_000));
    assert_eq!(text.prices[3].rates.output, None);

    query.model = "gpt-image-fixture".into();
    let image = view(&query, None, Some(&prices), &verified, 1000);
    assert!(image.prices.is_empty());
    let image = image.image.unwrap();
    assert_eq!(image.output_micro_usd_per_image, Some(12_000));
    assert_eq!(image.input_micro_usd_per_image_token, Some(3_000_000));

    query.model = "some-provider/other-fixture".into();
    assert!(
        view(&query, None, Some(&prices), &verified, 1000)
            .prices
            .is_empty()
    );
    query.scope = Scope::Api;
    let source = view(&query, None, Some(&prices), &verified, 1000);
    assert_eq!(source.prices[0].rates.output, Some(0));
    assert_eq!(source.prices[0].rates.cache_read, None);
}

#[test]
fn model_table_uses_base_reference_rates_without_inventing_missing_prices() {
    let prices = PricingCatalog::from_litellm_payload(&json!({
        "gpt-fixture": {
            "litellm_provider": "openai", "input_cost_per_token": "0.0000025",
            "cache_read_input_token_cost": "0", "output_cost_per_token": "0.000008",
            "input_cost_per_token_above_128k_tokens": "0.000004"
        },
        "azure/gpt-foreign": {
            "litellm_provider": "azure", "input_cost_per_token": "0.000001", "output_cost_per_token": "0.000003"
        },
        "gpt-image-fixture": {
            "litellm_provider": "openai", "mode": "image_generation", "output_cost_per_image": "0.012"
        }
    }), None, Some(1), false).unwrap();
    let verified: PublicPricing = serde_json::from_value(json!({
        "official": {
            "gpt-fixture": {
                "input": "3", "output": "9", "source": "https://provider.example/pricing", "expires_at_s": 100
            }
        }
    })).unwrap();
    let project = |now| {
        let mut rows = json!([
            { "model": "gpt-fixture", "local": { "only": true, "enabled": false } },
            { "model": "azure/gpt-foreign", "local": { "only": true } },
            { "model": "azure/gpt-foreign", "local": { "only": false } },
            { "model": "gpt-image-fixture", "local": { "only": true } },
            { "model": "missing" },
        ]);
        project_layout_prices(rows.as_array_mut().unwrap(), Some(&prices), &verified, now);
        rows
    };
    let official = project(99_999);
    assert_eq!(
        official[0]["reference"],
        json!({
            "kind": "official", "rates": { "input": "3.000000000000", "output": "9.000000000000" }
        })
    );
    let parsed = project(100_000);
    assert_eq!(
        parsed[0]["reference"],
        json!({
            "kind": "catalog", "rates": { "input": "2.500000000000", "cached": "0.000000000000", "output": "8.000000000000" }
        })
    );
    assert_eq!(parsed[0]["local"]["enabled"], false);
    assert!(parsed[1].get("reference").is_none());
    assert_eq!(parsed[2]["reference"]["rates"]["output"], "3.000000000000");
    assert!(parsed[2]["reference"]["rates"].get("cached").is_none());
    assert!(parsed[3].get("reference").is_none() && parsed[4].get("reference").is_none());
    assert_eq!(
        project(DEFAULT_CATALOG_MAX_AGE_MS + 1)[0]["reference"]["kind"],
        "cached_catalog"
    );
}

#[test]
fn model_table_keeps_cache_write_durations_and_their_provenance() {
    let prices = PricingCatalog::from_litellm_payload(&json!({
        "claude-fixture": {
            "litellm_provider": "anthropic",
            "input_cost_per_token": "0.000003", "output_cost_per_token": "0.000015",
            "cache_read_input_token_cost": "0.0000003",
            "cache_creation_input_token_cost": "0.00000375",
            "cache_creation_input_token_cost_above_1hr": "0.000006",
            "cache_creation_input_token_cost_above_200k_tokens": "0.0000075"
        },
        "responses-fixture": {
            "litellm_provider":"openai", "input_cost_per_token":8e-6, "output_cost_per_token":40e-6,
            "cache_read_input_token_cost":0, "cache_creation_input_token_cost":10e-6,
            "cache_creation_input_token_cost_above_12hr":21e-6
        }
    }), None, Some(1), false).unwrap();
    let mut rows = [json!({ "model": "responses-fixture" })];
    project_layout_prices(&mut rows, Some(&prices), &PublicPricing::default(), 1);
    assert_eq!(
        rows[0]["reference"]["rates"],
        json!({
            "input":"8.000000000000", "output":"40.000000000000", "cached":"0.000000000000",
            "cacheWrite30m":"10.000000000000", "cacheWrite12h":"21.000000000000"
        })
    );
    let verified: PublicPricing = serde_json::from_value(json!({
        "official": {
            "claude-fixture": {
                "input": "4", "output": "20", "source": "https://provider.example/pricing",
                "expires_at_s": DEFAULT_CATALOG_MAX_AGE_MS / 1000 + 100
            }
        }
    }))
    .unwrap();
    let project = |config: &PublicPricing, now| {
        let mut rows = [json!({ "model": "claude-fixture" })];
        project_layout_prices(&mut rows, Some(&prices), config, now);
        rows[0]["reference"].clone()
    };
    assert_eq!(
        project(&PublicPricing::default(), 1),
        json!({
            "kind": "catalog",
            "rates": {
                "input": "3.000000000000", "output": "15.000000000000", "cached": "0.300000000000",
                "cacheWrite5m": "3.750000000000", "cacheWrite1h": "6.000000000000"
            }
        })
    );
    assert_eq!(
        project(&verified, DEFAULT_CATALOG_MAX_AGE_MS + 1),
        json!({
            "kind": "official", "cache_write_kind": "cached_catalog",
            "rates": {
                "input": "4.000000000000", "output": "20.000000000000",
                "cacheWrite5m": "3.750000000000", "cacheWrite1h": "6.000000000000"
            }
        })
    );
}

#[test]
fn draft_references_require_fresh_dated_exact_quotes() {
    let fixture = |stamp, stale| {
        PricingCatalog::from_litellm_payload(&json!({
        "fixture": {"input_cost_per_token": "0.000008", "output_cost_per_token": "0.00004"},
        "openai/gpt-fixture": {"litellm_provider":"openai", "input_cost_per_token": "0.000001",
            "output_cost_per_token": "0.000002"}
    }), None, stamp, stale).unwrap()
    };
    let current = fixture(Some(1000), false);
    let price = catalog_reference(&current, "fixture", 1).unwrap();
    assert_eq!(price.input.to_string(), "8.000000000000");
    assert_eq!(price.output.to_string(), "40.000000000000");
    assert_eq!(price.cached, None);
    assert!(catalog_reference(&current, "fixture", price.expires_at_s).is_none());
    assert!(catalog_reference(&current, "fixture", 0).is_none());
    assert!(catalog_reference(&current, "gpt-fixture", 1).is_none());
    assert!(catalog_reference(&fixture(None, false), "fixture", 1).is_none());
    assert!(catalog_reference(&fixture(Some(1000), true), "fixture", 1).is_none());
}

#[test]
fn query_keeps_exact_scoped_ids_and_rejects_patterns() {
    assert_eq!(
        model_query(Some("model=vendor%2Ftest%3A2&scope=api"))
            .unwrap()
            .model,
        "vendor/test:2"
    );
    let scoped = "model=vendor%2Ftest%3A2&scope=api&source_id=00000000-0000-0000-0000-000000000003";
    assert_eq!(
        model_query(Some(scoped)).unwrap().source_id,
        Some(Uuid::from_u128(3))
    );
    for invalid in [
        "model=gpt-fixture",
        "model=wrong*&scope=accounts",
        "model=%20foo&scope=api",
        "model=one&model=two&scope=api",
        "model=foo&scope=accounts&limit=1",
        "model=one&scope=api&source_id=00000000-0000-0000-0000-000000000000",
        "model=one&scope=api&source_id=invalid",
        "model=one&scope=accounts&source_id=00000000-0000-0000-0000-000000000003",
    ] {
        assert!(model_query(Some(invalid)).is_none(), "{invalid}");
    }
}

#[test]
fn source_observation_has_separate_prices_exact_boundaries_and_no_raw_fields() {
    let id = Uuid::from_u128(27);
    let mut row = json!({"observedAtMs":1, "expiresAtMs":2, "details":{
        "endpoints":{"messages":{"status":"unknown", "reasoningEfforts":["low","high"],
            "tokenLimits":{"input":256000,"output":8192}}},
        "price":{"input":2, "cacheRead":0, "output":8, "cacheWrite5m":4,
            "above128k":{"inclusive":true,"standard":{"input":5}},
            "priority":{"input":10,"output":20}}
    }});
    let read = source_reference(id, row.clone()).unwrap();
    let view = serde_json::to_value(read).unwrap();
    assert_eq!(view["sourceId"], json!(id));
    assert_eq!(view["prices"][0]["rates"]["cacheRead"], 0);
    assert_eq!(view["prices"][1]["aboveInputTokens"], 127999);
    assert_eq!(view["prices"][1]["rates"]["input"], 5);
    assert_eq!(view["prices"][1]["rates"]["cacheWrite5m"], 4);
    assert_eq!(view["prices"][2]["tier"], "priority");
    assert_eq!(view["endpoints"]["messages"]["tokenLimits"]["output"], 8192);
    assert!(source_reference(id, json!({})).is_none());
    for invalid in [
        json!({"status":"confirmed"}),
        json!({"status":"declared","reasoningEfforts":["untrusted-value"]}),
        json!({"status":"unknown","features":{"images":"confirmed"}}),
        json!({"status":"unknown","tokenLimits":{"input":0}}),
        json!({"status":"declared","tokenLimits":{"context":256,"output":257}}),
        json!({"status":"unknown","serviceTiers":["standard","fast","standard"]}),
        json!({"status":"unknown","credentials":"private"}),
    ] {
        row["details"]["endpoints"]["messages"] = invalid;
        assert!(source_reference(id, row.clone()).is_none());
    }
}
