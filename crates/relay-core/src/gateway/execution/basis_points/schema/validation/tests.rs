use super::*;
use serde_json::json;
use std::time::Instant;

#[test]
fn memory_diagnostics_distinguish_input_bytes_from_compiled_validator_memory() {
    let schema = json!({"type":"string","description":"synthetic-private-schema"});
    validator(&schema).unwrap();
    let snapshot = cache_memory_diagnostics();
    assert_eq!(snapshot.key, "schema_validators");
    assert_eq!(snapshot.basis, "schema_input");
    assert_eq!(snapshot.limit_bytes, Some(MAX_RETAINED_SCHEMA_BYTES));
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("synthetic-private-schema")
    );
}

#[test]
fn cached_validator_keeps_the_original_contract_and_detects_schema_changes() {
    let schema = json!({"type":"object","properties":{"query":{"type":"string","minLength":2}},"required":["query"],"additionalProperties":false});
    let first = validator(&schema).unwrap();
    assert!(Arc::ptr_eq(&first, &validator(&schema).unwrap()));
    assert!(first.is_valid(&json!({"query":"ok"})));
    assert!(!first.is_valid(&json!({"query":"x"})));
    assert!(!first.is_valid(&json!({"query":"ok","extra":true})));
    let mut changed = schema.clone();
    changed["properties"]["query"]["minLength"] = json!(3);
    let changed_validator = validator(&changed).unwrap();
    assert!(!Arc::ptr_eq(&first, &changed_validator));
    assert!(!changed_validator.is_valid(&json!({"query":"ok"})));
    assert!(first.is_valid(&json!({"query":"ok"})));
}

#[test]
fn large_schemas_bypass_cache_without_losing_validation() {
    let schema = json!({"type":"integer","description":"x".repeat(MAX_SCHEMA_BYTES)});
    let first = validator(&schema).unwrap();
    let second = validator(&schema).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(second.is_valid(&json!(1)));
    assert!(!second.is_valid(&json!("1")));
}

#[test]
fn concurrent_compilation_reuses_one_retained_validator() {
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                validator(&json!({"type":"string","const":"synthetic-concurrent-schema"})).unwrap()
            })
        })
        .collect();
    let validators: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert!(
        validators
            .iter()
            .all(|value| Arc::ptr_eq(&validators[0], value))
    );
}

#[test]
#[ignore = "local validator compilation benchmark; no provider requests"]
fn repeated_catalog_validation_latency() {
    let schemas: Vec<_> = (0..296)
        .map(|index| {
            json!({
                "type":"object", "title":format!("synthetic-tool-{index}"),
                "properties":{
                    "query":{"type":"string","minLength":1},
                    "limit":{"type":"integer","minimum":1,"maximum":100},
                    "options":{"type":"array","items":{"enum":["a","b","c"]}}
                }, "required":["query"], "additionalProperties":false
            })
        })
        .collect();
    let cold_start = Instant::now();
    for schema in &schemas {
        validator(schema).unwrap();
    }
    let cold = cold_start.elapsed();
    let start = Instant::now();
    for _ in 0..10 {
        for schema in &schemas {
            std::hint::black_box(jsonschema::options().offline().build(schema).unwrap());
        }
    }
    let uncached = start.elapsed();
    let start = Instant::now();
    for _ in 0..10 {
        for schema in &schemas {
            std::hint::black_box(validator(schema).unwrap());
        }
    }
    eprintln!(
        "296 schemas: first cold pass={cold:?}; 10 passes: compile={uncached:?}, cached={:?}",
        start.elapsed()
    );
}
