use jsonschema::{Draft, Validator};
use serde_json::{Value, json};

fn compile_draft202012(schema: &Value) -> Validator {
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(schema)
        .expect("valid JSON Schema draft 2020-12")
}

#[test]
fn embedded_schema_matches_contract_and_is_valid_draft202012() {
    let embedded: Value = serde_json::from_str(agentic_query::dsl::dsl_schema()).unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../schemas/query-dsl.schema.json")).unwrap();
    assert_eq!(embedded, contract);
    let validator = compile_draft202012(&embedded);
    assert!(validator.is_valid(&json!({"from": "articles"})));
}

#[test]
fn json_schema_and_rust_validator_agree_on_corpus() {
    let schema: Value = serde_json::from_str(agentic_query::dsl::dsl_schema()).unwrap();
    let validator = compile_draft202012(&schema);

    let valid: Vec<Value> = vec![
        json!({"from": "t"}),
        json!({"from": "t", "match": {"fields": ["a", "b"], "query": "hi"}}),
        json!({"from": "t", "match": {"fields": ["a"], "query": "", "op": "contains"}, "limit": 100, "offset": 100000}),
        json!({"from": "t", "filter": {"field": "a", "op": "eq", "value": "x"}}),
        json!({"from": "t", "filter": {"field": "a", "op": "ne", "value": 3.25}}),
        json!({"from": "t", "filter": {"field": "a", "op": "gt", "value": 1}}),
        json!({"from": "t", "filter": {"and": [
            {"field": "a", "op": "gte", "value": 1},
            {"or": [{"field": "b", "op": "in", "value": [1, 2, 3]}, {"field": "c", "op": "is_null"}]}
        ]}}),
        json!({"from": "t", "filter": {"field": "c", "op": "is_null", "value": null}, "sort": [{"field": "id", "order": "desc"}, {"field": "a"}]}),
        json!({"from": "t", "filter": {"field": "tags", "op": "in", "value": ["a", "b"]}}),
    ];

    for v in &valid {
        let s = v.to_string();
        assert!(validator.is_valid(v), "schema should accept {s}");
        assert!(
            agentic_query::parse_query_dsl(&s).is_ok(),
            "rust should accept {s}"
        );
    }

    let invalid: Vec<Value> = vec![
        json!({}),
        json!({"from": "t", "filters": []}),
        json!({"from": "t", "match": {"fields": [], "query": "x"}}),
        json!({"from": "t", "match": {"fields": ["a"], "query": "x", "op": "like"}}),
        json!({"from": "t", "filter": {"and": [{"field": "a", "op": "eq", "value": 1}], "or": []}}),
        json!({"from": "t", "filter": {"field": "a", "op": "eq", "value": null}}),
        json!({"from": "t", "filter": {"field": "a", "op": "gt", "value": 1, "extra": null}}),
        json!({"from": "t", "filter": {"field": "a", "op": "in", "value": []}}),
        json!({"from": "t", "filter": {"field": "a", "op": "in", "value": [1, "a"]}}),
        json!({"from": "t", "filter": {"field": "a", "op": "is_null", "value": 1}}),
        json!({"from": "t", "limit": 0}),
        json!({"from": "t", "limit": 101}),
        json!({"from": "t", "offset": -1}),
        json!({"from": "t", "sort": [{"field": "a", "order": "descending"}]}),
        json!({"from": ""}),
    ];

    for v in &invalid {
        assert!(!validator.is_valid(v), "schema should reject {v}");
        let err = agentic_query::parse_query_dsl(&v.to_string()).expect_err(&v.to_string());
        assert_eq!(err.code, agentic_query::ErrorCode::InvalidDsl, "case {v}");
    }
}

#[test]
fn response_schemas_validate_serialized_types() {
    use agentic_query::{ErrorBody, ErrorCode, ErrorResponse, QueryResult};

    let ok_schema: Value =
        serde_json::from_str(include_str!("../schemas/query-result.schema.json")).unwrap();
    let err_schema: Value =
        serde_json::from_str(include_str!("../schemas/query-error.schema.json")).unwrap();
    let ok_val = compile_draft202012(&ok_schema);
    let err_val = compile_draft202012(&err_schema);

    let mut row = std::collections::BTreeMap::new();
    row.insert("id".to_string(), json!(1));
    row.insert("title".to_string(), json!("hi"));
    row.insert("deleted".to_string(), Value::Null);
    let result = QueryResult {
        schema_version: "1.0".to_string(),
        query_id: "q_1_2_3".to_string(),
        source_table: "articles".to_string(),
        row_count: 1,
        rows: vec![row],
        executed_sql: "SELECT * FROM \"ai_search_db\".\"articles\" LIMIT 10 OFFSET 0".to_string(),
    };
    let j = serde_json::to_value(&result).unwrap();
    assert!(
        ok_val.is_valid(&j),
        "result failed schema: {:?}",
        ok_val.validate(&j).err()
    );

    for code in ErrorCode::ALL {
        let body = ErrorBody {
            code,
            message: "sample error".to_string(),
            retryable: false,
        };
        let resp = ErrorResponse {
            schema_version: "1.0".to_string(),
            query_id: "q_test-1".to_string(),
            error: body,
        };
        let j = serde_json::to_value(&resp).unwrap();
        assert!(err_val.is_valid(&j), "error resp failed schema: {j}");
    }
}
