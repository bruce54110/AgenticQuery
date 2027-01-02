use std::collections::BTreeSet;
use std::error::Error;
use std::time::{Duration, Instant};

use agentic_query::semantic::{
    DatasetDef, ExpressionKind, FieldDef, MetricDef, ModelFile, TrustConfig, parse_expression,
    parse_model, validate_model,
};
use serde_json::{Value, json};

fn schema_json() -> Value {
    let raw =
        std::fs::read_to_string("specs/003-semantic-model-expr/contracts/model-file.schema.json")
            .expect("contract schema file must exist");
    serde_json::from_str(&raw).expect("contract schema must be valid JSON")
}

fn minimal_yaml() -> &'static str {
    r#"
name: demo
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - { name: order_id, expression: order_id, datatype: string }
    metrics:
      - { name: order_cnt, label: 订单数, expression: "COUNT(*)" }
"#
}

fn yaml_to_json(yaml_text: &str) -> Value {
    let yv: serde_yaml::Value = serde_yaml::from_str(yaml_text)
        .unwrap_or_else(|e| panic!("test yaml invalid: {e}\n---\n{yaml_text}"));
    serde_json::to_value(yv).expect("yaml converts to json")
}

#[test]
fn schema_positive_models_accepted_by_both() {
    let validator = jsonschema::validator_for(&schema_json()).expect("schema compiles");
    let rich_trust = r#"
name: rich_model
description: 完整护栏示例
datasets:
  - name: sales
    source: db.sales
    primary_key: [id]
    time_field: created_at
    fields:
      - { name: id, expression: id, datatype: string }
      - { name: amt, expression: amt, datatype: decimal }
      - { name: secret, expression: secret, datatype: string, exposed: false }
      - { name: created_at, expression: created_at, datatype: timestamp }
    metrics:
      - { name: total_amt, label: 总额, description: 累计金额, expression: "SUM(amt)", additivity: additive, time_field: created_at }
relationships:
  - { name: self_one, from: sales, to: sales, from_columns: [id], to_columns: [id], cardinality: one_to_one }
trust:
  timezone: UTC
  primary_time_field: created_at
  max_time_span_days: 30
  default_limit: 20
  max_limit: 100
  fixed_filters:
    - { field: secret, op: is_null }
  keywords:
    - { words: ["总额"], allow_metrics: ["total_amt"] }
  require_raw_query: true
  require_time_range: true
policy:
  label: restricted
  dataset_filters:
    sales:
      - { field: amt, op: gt, value: 0 }
"#;

    let two_ds_policy = r#"
name: two_ds_policy
datasets:
  - name: orders
    source: orders
    primary_key: [id]
    fields:
      - { name: id, expression: id, datatype: string }
      - { name: amt, expression: amt, datatype: number }
    metrics:
      - { name: amt_sum, label: 金额合计, expression: "SUM(amt)" }
  - name: items
    source: items
    primary_key: [id]
    fields:
      - { name: id, expression: id, datatype: string }
policy:
  dataset_filters:
    orders:
      - { field: amt, op: in, value: [10, 20] }
"#;
    for yaml in [
        minimal_yaml().to_string(),
        rich_trust.to_string(),
        two_ds_policy.to_string(),
        two_ds_policy.replace("two_ds_policy", "two_ds_policy_b"),
    ] {
        let inst = yaml_to_json(&yaml);
        assert!(validator.is_valid(&inst), "schema should accept `{yaml}`");
        parse_model(&yaml).expect("code parser should accept positive model");
    }

    // Also verify parsed ModelFile serializes to JSON accepted by schema (is_null value present as null).
    let m = parse_model(rich_trust).unwrap();
    let round_trip = serde_json::to_value(&m).unwrap();
    assert!(
        validator.is_valid(&round_trip),
        "serialized ModelFile must satisfy schema: {round_trip}"
    );
}

#[test]
fn schema_structural_negatives_rejected_by_both() {
    let validator = jsonschema::validator_for(&schema_json()).expect("schema compiles");
    let base = minimal_yaml().trim().to_string();

    let big_in_items = (0..1001)
        .map(|i| format!("{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut cases: Vec<String> = vec![
        format!("{base}\nunknown_top: 1"),
        base.replace("datatype: string", "datatype: string, extra_field: 1"),
        base.replace("name: demo", "name: Bad-Name"),
        base.replace("    primary_key: [order_id]\n", ""),
        base.replace("datatype: string", "datatype: uuid"),
        base.replace(
            "expression: \"COUNT(*)\"",
            "expression: \"COUNT(*)\" , additivity: bogus",
        ),
        format!("{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: in, value: [] }}"),
        format!(
            "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: in, value: [{big_in_items}] }}"
        ),
        format!(
            "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: in, value: [1, null] }}"
        ),
        format!(
            "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: eq, value: null }}"
        ),
        format!(
            "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: is_null, value: 'not_null' }}"
        ),
        format!(
            "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: in, value: [{{a: 1}}] }}"
        ),
    ];
    cases.push(format!(
        "{base}\ntrust:\n  fixed_filters:\n    - {{ field: order_id, op: in, value: [[1, 2]] }}"
    ));

    for yaml in &cases {
        let inst = yaml_to_json(yaml);
        assert!(
            !validator.is_valid(&inst),
            "schema should reject case: {yaml}"
        );
        let err = parse_model(yaml).expect_err("parse_model must reject structural case");
        assert!(
            err.code().as_str() == "MODEL_PARSE_ERROR"
                || err.code().as_str() == "INVALID_MODEL_CONFIG",
            "unexpected code {} for case {yaml}",
            err.code().as_str()
        );
    }

    // Semantic reference errors need NOT fail JSON Schema, but MUST fail parse_model.
    let semantic_bad = base.replace("primary_key: [order_id]", "primary_key: [not_declared]");
    assert!(parse_model(&semantic_bad).is_err());
}

fn object_keys(v: &Value) -> BTreeSet<String> {
    v["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[test]
fn schema_and_serde_fields_do_not_drift() {
    let schema = schema_json();
    assert_eq!(schema["additionalProperties"], json!(false));
    let mut expected: Vec<(&str, Vec<&str>)> = vec![
        (
            "",
            vec![
                "name",
                "description",
                "datasets",
                "relationships",
                "trust",
                "policy",
            ],
        ),
        (
            "$defs/field",
            vec!["name", "expression", "datatype", "exposed"],
        ),
        (
            "$defs/metric",
            vec![
                "name",
                "label",
                "description",
                "expression",
                "additivity",
                "time_field",
            ],
        ),
        (
            "$defs/dataset",
            vec![
                "name",
                "source",
                "primary_key",
                "time_field",
                "fields",
                "metrics",
            ],
        ),
        (
            "$defs/relationship",
            vec![
                "name",
                "from",
                "to",
                "from_columns",
                "to_columns",
                "cardinality",
            ],
        ),
        ("$defs/filterParam", vec!["field", "op", "value"]),
        ("$defs/keywordRule", vec!["words", "allow_metrics"]),
        (
            "$defs/trust",
            vec![
                "timezone",
                "primary_time_field",
                "max_time_span_days",
                "default_limit",
                "max_limit",
                "fixed_filters",
                "keywords",
                "require_raw_query",
                "require_time_range",
            ],
        ),
        ("$defs/policy", vec!["label", "dataset_filters"]),
    ];
    expected.sort_by_key(|(k, _)| *k);

    let mut nodes: Vec<(String, &Value)> = Vec::new();
    nodes.push(("".to_string(), &schema));
    if let Some(defs) = schema["$defs"].as_object() {
        for (k, v) in defs {
            if v["type"] == "object" && v["additionalProperties"] == json!(false) {
                nodes.push((format!("$defs/{k}"), v));
            }
        }
    }
    nodes.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        nodes.len(),
        expected.len(),
        "unexpected set of deny-unknown object nodes in schema"
    );

    for ((path, node), (exp_path, exp_keys)) in nodes.iter().zip(expected.iter()) {
        assert_eq!(path, exp_path);
        let got: BTreeSet<String> = object_keys(node);
        let want: BTreeSet<String> = exp_keys.iter().map(|s| s.to_string()).collect();
        assert_eq!(got, want, "keys mismatch at schema node {path}");
    }

    let trust_defaults = serde_json::to_value(TrustConfig::default()).unwrap();
    for (key, val) in trust_defaults.as_object().unwrap() {
        assert_eq!(
            &schema["$defs"]["trust"]["properties"][key]["default"], val,
            "default mismatch for trust.{key}"
        );
    }
}

#[test]
fn yaml_source_chain_preserved_via_parse_model() {
    for bad in ["name: demo\ndatasets:\n  - [broken", "name: [a\n  b"] {
        let err = parse_model(bad).unwrap_err();
        assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");
        let src = err.source().expect("source chain must exist");
        assert!(src.downcast_ref::<serde_yaml::Error>().is_some());
    }
}

struct XorShift64(u64);
impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn sc004_1000_random_malformed_inputs_never_panic() {
    let alphabet = [
        "(", ")", "SUM(", "a", "1", "'", ";", "SELECT", "+", " ", "\"", "*", "&a", "IN", "NULL",
        "--", "CASE", "WHEN", "END", "FILTER",
    ];
    let mut rng = XorShift64(0x9E37_79B9_7F4A_7C15);
    for i in 0..1_200u32 {
        let n = (rng.next_u64() % 30 + 1) as usize;
        let mut s = String::new();
        for _ in 0..n {
            let idx = (rng.next_u64() as usize) % alphabet.len();
            s.push_str(alphabet[idx]);
        }
        if i % 100 == 0 {
            s = format!("SUM('{}')", "x".repeat(17_000));
        } else if i % 97 == 0 {
            s = format!("{}{}", "(".repeat(150), ")".repeat(150));
        }
        let s_expr = s.clone();
        let expr_res = std::panic::catch_unwind(|| {
            for kind in [ExpressionKind::FieldScalar, ExpressionKind::MetricAggregate] {
                let parsed = parse_expression(&s_expr, kind);
                if let Ok(p) = parsed {
                    let recomputed = agentic_query::semantic::ExprSummary::from_expr(&p.root);
                    assert_eq!(p.summary, recomputed);
                }
            }
        });
        assert!(
            expr_res.is_ok(),
            "expression parsing panicked on input #{i}"
        );

        let model_input = if i % 3 == 0 {
            format!("name: {s}\ndatasets: []")
        } else {
            s
        };
        let model_res = std::panic::catch_unwind(|| {
            if let Ok(m) = parse_model(&model_input) {
                assert!(
                    validate_model(&m).is_ok(),
                    "parse_model returned Ok on invalid model"
                );
            }
        });
        assert!(model_res.is_ok(), "model parsing panicked on input #{i}");
    }
}

#[test]
fn sc005_typical_scale_load_under_one_second() {
    let mut datasets = Vec::new();
    for d in 0..10 {
        let mut fields = vec![FieldDef {
            name: "id".into(),
            expression: "id".into(),
            datatype: agentic_query::semantic::DataType::String,
            exposed: true,
        }];
        for f in 0..49 {
            fields.push(FieldDef {
                name: format!("f{f}"),
                expression: format!("f{f}"),
                datatype: agentic_query::semantic::DataType::Number,
                exposed: true,
            });
        }
        let mut metrics = Vec::new();
        for m in 0..20 {
            let expr = if m < 10 {
                "COUNT(*)".to_string()
            } else {
                "SUM(f0)".to_string()
            };
            metrics.push(MetricDef {
                name: format!("m{m}"),
                label: format!("指标{m}"),
                description: String::new(),
                expression: expr,
                additivity: None,
                time_field: None,
            });
        }
        datasets.push(DatasetDef {
            name: format!("ds{d}"),
            source: format!("ds{d}"),
            primary_key: vec!["id".into()],
            fields,
            time_field: None,
            metrics,
        });
    }
    let model = ModelFile {
        name: "big_model".into(),
        description: String::new(),
        datasets,
        relationships: Vec::new(),
        trust: TrustConfig::default(),
        policy: None,
    };
    let yaml = serde_yaml::to_string(&model).unwrap();
    let start = Instant::now();
    let parsed = parse_model(&yaml).expect("large valid model must load");
    let elapsed = start.elapsed();
    assert_eq!(parsed.datasets.len(), 10);
    assert!(
        elapsed < Duration::from_secs(1),
        "loading took too long: {elapsed:?}"
    );
}
