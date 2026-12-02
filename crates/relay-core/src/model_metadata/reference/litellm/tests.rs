use super::*;

#[test]
fn projection_moves_fields_in_revision_order() {
    let input = json!({
        "sample_spec": {"litellm_provider":"synthetic"},
        "no-provider": {"max_input_tokens": 128},
        "synthetic/model": {
            "litellm_provider": "synthetic",
            "supported_output_modalities": ["text"],
            "supported_modalities": ["text", "image"],
            "supports_high_reasoning_effort": true,
            "max_output_tokens": 128,
            "max_input_tokens": 256,
            "supports_function_calling": false,
            "aliases": ["synthetic/alias"],
            "max_tokens": 512,
            "input_cost_per_token": 0.001,
        }
    });
    let alias = input["synthetic/model"]["aliases"][0]
        .as_str()
        .unwrap()
        .as_ptr();
    let projected = project_records(Some(input));
    let [(id, record)] = projected.as_slice() else {
        panic!("one model record expected");
    };
    assert_eq!(id, "synthetic/model");
    assert_eq!(record["aliases"][0].as_str().unwrap().as_ptr(), alias);
    let expected = json!({
        "tool_call": false,
        "aliases": ["synthetic/alias"],
        "supported_modalities": ["text", "image"],
        "supported_output_modalities": ["text"],
        "reasoning_effort_levels": ["high"],
        "modalities": {"input": ["text", "image"], "output": ["text"]},
        "limit": {"input": 256, "output": 128},
    });
    assert_eq!(
        serde_json::to_vec(record).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}
