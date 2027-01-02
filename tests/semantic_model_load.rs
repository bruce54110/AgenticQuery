use std::error::Error;

use agentic_query::semantic::{Cardinality, DataType, FilterOpKind, parse_model};
use serde_json::json;

const MINIMAL_YAML: &str = r#"
name: demo
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - { name: order_id, expression: order_id, datatype: string }
    metrics:
      - { name: order_cnt, label: 订单数, expression: "COUNT(*)" }
"#;

fn full_sales_yaml() -> String {
    r#"
name: sales
description: 销售分析模型
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    time_field: paid_at
    fields:
      - { name: order_id, expression: order_id, datatype: string }
      - { name: product_id, expression: product_id, datatype: string }
      - { name: order_amount, expression: order_amount, datatype: decimal }
      - { name: pay_amount, expression: pay_amount, datatype: decimal }
      - { name: status, expression: status, datatype: string }
      - { name: is_test, expression: is_test, datatype: boolean, exposed: false }
      - { name: created_at, expression: created_at, datatype: timestamp }
      - { name: paid_at, expression: paid_at, datatype: timestamp }
    metrics:
      - { name: order_amount, label: 下单成交额, expression: "SUM(order_amount)", additivity: additive, time_field: created_at }
      - { name: paid_amount, label: 支付成交额, expression: "SUM(pay_amount) FILTER (WHERE status IN ('paid','settled'))", additivity: additive, time_field: paid_at }
      - { name: cash_received, label: 实收金额, expression: "SUM(pay_amount) FILTER (WHERE status = 'paid')", additivity: additive, time_field: paid_at }
      - { name: paid_order_count, label: 支付订单数, expression: "COUNT(*) FILTER (WHERE status = 'paid')", time_field: paid_at }
  - name: products
    source: products
    primary_key: [product_id]
    fields:
      - { name: product_id, expression: product_id, datatype: string }
      - { name: name, expression: name, datatype: string }
      - { name: category, expression: category, datatype: string }
relationships:
  - { name: orders_to_products, from: orders, to: products, from_columns: [product_id], to_columns: [product_id], cardinality: many_to_one }
trust:
  fixed_filters:
    - { field: is_test, op: eq, value: false }
  keywords:
    - words: ["实收", "到账", "回款"]
      allow_metrics: ["cash_received"]
policy:
  label: east-dept-only
  dataset_filters:
    orders:
      - { field: product_id, op: in, value: ["P1"] }
"#
    .to_string()
}

#[test]
fn story2_minimal_defaults() {
    let m = parse_model(MINIMAL_YAML).expect("minimal model must load");
    assert_eq!(m.name, "demo");
    assert_eq!(m.description, "");
    assert_eq!(m.datasets.len(), 1);
    assert!(m.datasets[0].time_field.is_none());
    assert!(m.datasets[0].metrics[0].additivity.is_none());
    assert!(m.datasets[0].metrics[0].time_field.is_none());
    assert_eq!(m.datasets[0].fields[0].datatype, DataType::String);
    assert!(m.datasets[0].fields[0].exposed);

    assert_eq!(m.trust.timezone, "Asia/Shanghai");
    assert!(m.trust.primary_time_field.is_none());
    assert_eq!(m.trust.max_time_span_days, 90);
    assert_eq!(m.trust.default_limit, 50);
    assert_eq!(m.trust.max_limit, 200);
    assert!(m.trust.fixed_filters.is_empty());
    assert!(m.trust.keywords.is_empty());
    assert!(!m.trust.require_raw_query);
    assert!(!m.trust.require_time_range);
    assert!(m.policy.is_none());
    assert!(m.relationships.is_empty());
}

#[test]
fn story2_full_model_preserves_fields() {
    let m = parse_model(&full_sales_yaml()).expect("full model must load");
    assert_eq!(m.name, "sales");
    assert_eq!(m.datasets.len(), 2);
    assert_eq!(m.datasets[0].fields.len(), 8);
    assert_eq!(m.datasets[0].metrics.len(), 4);
    assert!(!m.datasets[0].fields[5].exposed);
    assert_eq!(
        m.datasets[0].metrics[1].expression,
        "SUM(pay_amount) FILTER (WHERE status IN ('paid','settled'))"
    );
    assert_eq!(
        m.datasets[0].metrics[0].additivity,
        Some(agentic_query::semantic::Additivity::Additive)
    );
    assert_eq!(m.relationships.len(), 1);
    assert_eq!(m.relationships[0].cardinality, Cardinality::ManyToOne);
    assert_eq!(m.trust.fixed_filters.len(), 1);
    assert_eq!(m.trust.fixed_filters[0].op, FilterOpKind::Eq);
    assert_eq!(m.trust.fixed_filters[0].value, json!(false));
    assert_eq!(m.trust.keywords[0].words, vec!["实收", "到账", "回款"]);
    assert_eq!(m.trust.keywords[0].allow_metrics, vec!["cash_received"]);

    let policy = m.policy.expect("policy must be retained");
    assert_eq!(policy.label.as_deref(), Some("east-dept-only"));
    assert_eq!(policy.dataset_filters["orders"][0].op, FilterOpKind::In);
    assert_eq!(policy.dataset_filters["orders"][0].value, json!(["P1"]));
}

#[test]
fn structure_and_precheck_errors_return_model_parse() {
    let unknown_root = format!("{}\nturst: {{}}\n", MINIMAL_YAML.trim());
    let bad_type = r#"
name: demo
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - { name: order_id, expression: order_id, datatype: string, exposed: "yes_str" }
"#;
    let bad_additivity = MINIMAL_YAML.replace(
        "expression: \"COUNT(*)\"",
        "expression: \"COUNT(*)\" , additivity: bogus",
    );
    let bad_cardinality = format!(
        "{}\nrelationships:\n  - {{ name: r1, from: orders, to: orders, from_columns: [order_id], to_columns: [order_id], cardinality: many_to_many }}\n",
        MINIMAL_YAML.trim()
    );
    let string_pk = MINIMAL_YAML.replace("primary_key: [order_id]", "primary_key: order_id");
    let nested_unknown =
        MINIMAL_YAML.replace("datatype: string", "datatype: string, colum: order_id");
    let trust_unknown = format!("{}\ntrust:\n  max_lmit: 10\n", MINIMAL_YAML.trim());

    let anchor_case = r#"
name: demo
datasets:
  - name: a
    source: a
    primary_key: [id]
    fields: &fs
      - { name: id, expression: id, datatype: string }
  - name: b
    source: b
    primary_key: [id]
    fields: *fs
"#;
    let merge_case = r#"
name: demo
trust:
  <<: *defaults
datasets:
  - name: a
    source: a
    primary_key: [id]
    fields:
      - { name: id, expression: id, datatype: string }
"#;
    let merge_only_case = r#"
name: demo
trust:
  <<: { timezone: UTC }
datasets:
  - name: a
    source: a
    primary_key: [id]
    fields:
      - { name: id, expression: id, datatype: string }
"#;

    for bad in [
        "a: [unclosed",
        "",
        "- a\n- b",
        "name: demo\n",
        unknown_root.as_str(),
        bad_type,
        bad_additivity.as_str(),
        bad_cardinality.as_str(),
        string_pk.as_str(),
        nested_unknown.as_str(),
        trust_unknown.as_str(),
        anchor_case,
        merge_case,
        merge_only_case,
    ] {
        let err = parse_model(bad).expect_err("invalid model YAML must fail");
        assert_eq!(
            err.code().as_str(),
            "MODEL_PARSE_ERROR",
            "input `{bad}` got {err}"
        );
    }

    for alias_case in [anchor_case, merge_case, merge_only_case] {
        let err = parse_model(alias_case).unwrap_err();
        assert_eq!(
            err.details()["reason"],
            json!("yaml_anchor_or_alias"),
            "expected anchor reason for `{alias_case}`"
        );
    }
}

#[test]
fn star_in_strings_block_scalars_and_multiplication_not_false_positive() {
    let yaml = r#"
name: calc_demo
description: |
  * 第一项说明
  * 第二项 * 说明
trust:
  primary_time_field: ts
  fixed_filters:
    - { field: expr_note, op: eq, value: "*not_an_alias" }
datasets:
  - name: calc
    source: calc
    primary_key: [id]
    fields:
      - { name: id, expression: id, datatype: string }
      - { name: a, expression: a, datatype: number }
      - { name: b, expression: b, datatype: number }
      - { name: prod, expression: "a * b", datatype: number }
      - { name: ts, expression: ts, datatype: timestamp }
      - name: expr_note
        expression: 'note_text'
        datatype: string
    metrics:
      - { name: total_prod, label: 乘积合计, expression: "SUM(prod)" }
"#;
    parse_model(yaml).expect("multiplication and block scalar star text must load");
}

#[test]
fn yaml_syntax_errors_preserve_serde_yaml_source_chain() {
    for bad in ["a: [unclosed\n", "name: [broken: {"] {
        let err = parse_model(bad).unwrap_err();
        assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");
        let src = err
            .source()
            .expect("serde_yaml source chain must be preserved");
        assert!(src.downcast_ref::<serde_yaml::Error>().is_some());
        assert!(err.message().contains("line") || err.message().contains("column"));
    }
}
