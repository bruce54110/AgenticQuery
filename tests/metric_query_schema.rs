mod metric_query_support;

use std::collections::BTreeSet;

use agentic_query::semantic::metric_query::compile_metric_query;
use metric_query_support::base_model;
use serde_json::{Value, json};

fn schema_json() -> Value {
    serde_json::from_str(include_str!(
        "../specs/004-single-dataset-compiler/contracts/query-request.schema.json"
    ))
    .expect("schema json parses")
}

fn property_keys(node: &Value) -> BTreeSet<String> {
    node["properties"]
        .as_object()
        .expect("properties object")
        .keys()
        .cloned()
        .collect()
}

#[test]
fn us2_schema_root_and_defs_shape() {
    let s = schema_json();
    assert_eq!(s["additionalProperties"], json!(false));
    assert_eq!(
        property_keys(&s),
        ["metrics", "dimensions", "filters", "sort", "limit"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>()
    );
    let filter_def = &s["$defs"]["filter"];
    assert_eq!(filter_def["additionalProperties"], json!(false));
    assert_eq!(
        property_keys(filter_def),
        ["field", "op", "value"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>()
    );
    let ops: BTreeSet<String> = filter_def["properties"]["op"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ops,
        ["eq", "ne", "gt", "gte", "lt", "lte", "in", "is_null"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>()
    );
    let sort_def = &s["$defs"]["sortItem"];
    assert_eq!(sort_def["additionalProperties"], json!(false));
    assert_eq!(
        property_keys(sort_def),
        ["by", "order"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>()
    );
}

#[test]
fn us2_schema_and_code_agree_on_structural_cases() {
    let schema = schema_json();
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let model = base_model();

    let positives = [
        json!({"metrics":["order_amount"]}),
        json!({"metrics":["order_amount"],"dimensions":["product_id"]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"in","value":["P1"]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"is_null"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"is_null","value":null}]}),
        json!({"metrics":["order_amount"],"sort":[{"by":"order_amount","order":"asc"}]}),
        json!({"metrics":["order_amount"],"limit":1}),
    ];
    for req in positives {
        assert!(validator.is_valid(&req), "schema should accept {req}");
        assert!(
            compile_metric_query(&model, &req).is_ok(),
            "code should accept {req}"
        );
    }

    let negatives = [
        json!({"metrics":["order_amount"],"unknown_top":1}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-01-01"}}),
        json!({"metrics":["order_amount"],"group_by":["product_id"]}),
        json!({"metrics":[]}),
        json!({"metrics":["order_amount","order_amount"]}),
        json!({"metrics":["order_amount"],"dimensions":["product_id","product_id"]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"eq","value":"paid","extra":1}]}),
        json!({"metrics":["order_amount"],"filters":[{"op":"eq","value":"paid"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"bogus","value":"paid"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":(0..1001).map(|i| json!(i)).collect::<Vec<_>>()}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":["paid",null]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[{"a":1}]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"eq"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"eq","value":null}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"is_null","value":"x"}]}),
        json!({"metrics":["order_amount"],"limit":0}),
        json!({"metrics":["order_amount"],"limit":-5}),
    ];
    for req in negatives {
        assert!(!validator.is_valid(&req), "schema should reject {req}");
        assert!(
            compile_metric_query(&model, &req).is_err(),
            "code should reject {req}"
        );
    }
}

#[test]
fn us2_documented_schema_vs_code_boundaries() {
    let schema = schema_json();
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let model = base_model();

    // JSON Schema 的 integer 允许 10.0，代码按 FR-007 拒绝浮点写法。
    let float_limit = json!({"metrics":["order_amount"],"limit":10.0});
    assert!(validator.is_valid(&float_limit));
    let err = compile_metric_query(&model, &float_limit).unwrap_err();
    assert_eq!(err.code_str(), "E_INVALID_QUERY");
    assert_eq!(err.path(), Some("limit"));

    // Schema 不感知字段声明类型、时间过滤边界、sort 请求列集合或 exposed 权限。
    let code_only_rejections = [
        (
            json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"eq","value":"10"}]}),
            "E_INVALID_QUERY",
        ),
        (
            json!({"metrics":["order_amount"],"filters":[{"field":"created_at","op":"is_null"}]}),
            "E_INVALID_QUERY",
        ),
        (
            json!({"metrics":["order_amount"],"filters":[{"field":"is_test","op":"eq","value":false}]}),
            "FIELD_NOT_EXPOSED",
        ),
    ];
    for (req, expected_code) in code_only_rejections {
        assert!(
            validator.is_valid(&req),
            "schema structurally accepts {req}"
        );
        let err = compile_metric_query(&model, &req).unwrap_err();
        assert_eq!(err.code_str(), expected_code, "{req}");
    }
}
