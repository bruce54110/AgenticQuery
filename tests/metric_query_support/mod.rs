#![allow(dead_code)]

use std::collections::BTreeMap;

use agentic_query::semantic::{FilterOpKind, FilterParam, ModelFile, ModelPolicy, parse_model};
use duckdb::Connection;
use serde_json::{Value, json};

pub fn sample_model_yaml() -> String {
    r#"
name: sales_demo
description: README 5.1 canonical sales model
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - {name: order_id, expression: "order_id", datatype: string}
      - {name: product_id, expression: "product_id", datatype: string}
      - {name: order_amount, expression: "order_amount", datatype: number}
      - {name: pay_amount, expression: "pay_amount", datatype: number}
      - {name: status, expression: "status", datatype: string}
      - {name: is_test, expression: "is_test", datatype: boolean, exposed: false}
      - {name: created_at, expression: "created_at", datatype: timestamp}
      - {name: paid_at, expression: "paid_at", datatype: timestamp}
    metrics:
      - name: order_amount
        label: 下单成交额
        expression: SUM(order_amount)
        additivity: additive
      - name: paid_amount
        label: 支付成交额
        expression: "SUM(pay_amount) FILTER (WHERE status IN ('paid', 'settled'))"
        additivity: additive
      - name: cash_received
        label: 实收金额
        expression: "SUM(pay_amount) FILTER (WHERE status = 'paid')"
        additivity: additive
      - name: paid_order_count
        label: 支付订单数
        expression: "COUNT(*) FILTER (WHERE status = 'paid')"
      - name: total_order_count
        label: 总订单数
        expression: COUNT(*)
  - name: products
    source: products
    primary_key: [product_id]
    fields:
      - {name: product_id, expression: "product_id", datatype: string}
      - {name: name, expression: "name", datatype: string}
      - {name: category, expression: "category", datatype: string}
    metrics:
      - {name: product_count, label: 商品数, expression: COUNT(*)}
relationships:
  - name: orders_to_products
    from: orders
    to: products
    from_columns: [product_id]
    to_columns: [product_id]
    cardinality: many_to_one
trust:
  timezone: Asia/Shanghai
  default_limit: 50
  max_limit: 200
  fixed_filters:
    - {field: is_test, op: eq, value: false}
"#
    .to_string()
}

pub fn base_model() -> ModelFile {
    parse_model(&sample_model_yaml()).expect("sample model must be valid")
}

pub fn set_orders_policy(model: &mut ModelFile, filters: Vec<FilterParam>) {
    model.policy = Some(ModelPolicy {
        label: Some("test-row-policy".to_string()),
        dataset_filters: BTreeMap::from([("orders".to_string(), filters)]),
    });
}

pub fn filter_param(field: &str, op: FilterOpKind, value: Value) -> FilterParam {
    FilterParam {
        field: field.to_string(),
        op,
        value,
    }
}

pub fn setup_orders_conn() -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory duckdb");
    conn.execute_batch(
        r#"
        SET memory_limit = '512MB';
        SET threads = 4;
        CREATE TABLE orders (
            order_id VARCHAR,
            product_id VARCHAR,
            order_amount DOUBLE,
            pay_amount DOUBLE,
            status VARCHAR,
            is_test BOOLEAN,
            created_at TIMESTAMP,
            paid_at TIMESTAMP,
            extra_note VARCHAR
        );
        INSERT INTO orders VALUES
            ('O1', 'P1', 100.0, 100.0, 'paid',    false, TIMESTAMP '2026-12-01 10:00:00', TIMESTAMP '2026-12-01 10:05:00', 'note1'),
            ('O2', 'P1', 200.0, 200.0, 'paid',    false, TIMESTAMP '2026-12-01 11:00:00', TIMESTAMP '2026-12-01 11:05:00', 'note2'),
            ('O3', 'P2', 50.0,  50.0,  'paid',    true,  TIMESTAMP '2026-12-01 12:00:00', TIMESTAMP '2026-12-01 12:05:00', 'note3'),
            ('O4', 'P3', 80.0,  80.0,  'settled', false, TIMESTAMP '2026-12-02 09:00:00', TIMESTAMP '2026-12-02 09:05:00', 'note4'),
            ('O5', 'P2', 60.0,  0.0,   'created', false, TIMESTAMP '2026-12-02 10:00:00', NULL,                         'note5'),
            ('O6', 'P1', 40.0,  40.0,  'paid',    false, TIMESTAMP '2026-12-02 23:50:00', TIMESTAMP '2026-12-03 00:05:00', 'note6');
        "#,
    )
    .expect("seed standard orders table");
    conn
}

pub fn row_val(
    result: &agentic_query::semantic::metric_query::MetricQueryResult,
    row: usize,
    col: usize,
) -> &Value {
    &result.rows[row][col]
}

pub fn value_json_eq_num(v: &Value, expected: f64) -> bool {
    v.is_number() && (v.as_f64().unwrap_or(f64::NAN) - expected).abs() < 1e-9
}

pub fn metric_map(
    result: &agentic_query::semantic::metric_query::MetricQueryResult,
) -> BTreeMap<String, Value> {
    let mut map = BTreeMap::new();
    for row in &result.rows {
        let key = row[0].as_str().unwrap_or("").to_string();
        map.insert(key, row[1].clone());
    }
    map
}

pub fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn non_exposed_message_blob(model: &mut ModelFile, phys_expr: &str) {
    model.datasets[0].fields.iter_mut().for_each(|f| {
        if f.name == "is_test" {
            f.expression = phys_expr.to_string();
        }
    });
}

pub fn jq_contains(haystack: &Value, needle: &str) -> bool {
    haystack.to_string().contains(needle)
}

pub fn json_req(metrics: &[&str]) -> Value {
    json!({"metrics": metrics})
}

pub fn time_model_yaml(require_time_range: bool) -> String {
    let req_tr = if require_time_range { "true" } else { "false" };
    format!(
        r#"
name: sales_demo
description: Stage 03 canonical sales model with time axes
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - {{name: order_id, expression: "order_id", datatype: string}}
      - {{name: product_id, expression: "product_id", datatype: string}}
      - {{name: order_amount, expression: "order_amount", datatype: number}}
      - {{name: pay_amount, expression: "pay_amount", datatype: number}}
      - {{name: status, expression: "status", datatype: string}}
      - {{name: is_test, expression: "is_test", datatype: boolean, exposed: false}}
      - {{name: created_at, expression: "created_at", datatype: timestamp}}
      - {{name: paid_at, expression: "paid_at", datatype: timestamp}}
    metrics:
      - {{name: order_amount, label: 下单成交额, expression: SUM(order_amount), time_field: created_at}}
      - name: paid_amount
        label: 支付成交额
        expression: "SUM(pay_amount) FILTER (WHERE status IN ('paid', 'settled'))"
        time_field: paid_at
      - name: cash_received
        label: 实收金额
        expression: "SUM(pay_amount) FILTER (WHERE status = 'paid')"
        time_field: paid_at
      - name: paid_order_count
        label: 支付订单数
        expression: "COUNT(*) FILTER (WHERE status = 'paid')"
        time_field: paid_at
      - {{name: total_order_count, label: 总订单数, expression: COUNT(*), time_field: created_at}}
trust:
  timezone: Asia/Shanghai
  require_time_range: {req_tr}
  max_time_span_days: 90
  default_limit: 50
  max_limit: 200
  fixed_filters:
    - {{field: is_test, op: eq, value: false}}
"#
    )
}

pub fn time_model(require_time_range: bool) -> ModelFile {
    parse_model(&time_model_yaml(require_time_range)).expect("stage 03 time model must be valid")
}

pub fn write_demo_files(
    dir: &std::path::Path,
    model_yaml: &str,
    csv_text: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let model_path = dir.join("model.yaml");
    let csv_path = dir.join("orders.csv");
    std::fs::write(&model_path, model_yaml).expect("write model yaml");
    std::fs::write(&csv_path, csv_text).expect("write orders csv");
    (model_path, csv_path)
}

pub fn sample_orders_csv() -> String {
    [
        "order_id,product_id,order_amount,pay_amount,status,is_test,created_at,paid_at",
        "O1,P1,100,100,paid,false,2026-12-01 10:00:00,2026-12-01 10:05:00",
        "O2,P1,200,200,paid,false,2026-12-01 11:00:00,2026-12-01 11:05:00",
        "O3,P2,50,50,paid,true,2026-12-01 12:00:00,2026-12-01 12:05:00",
        "O4,P3,80,80,settled,false,2026-12-02 09:00:00,2026-12-02 09:05:00",
        "O5,P2,60,0,created,false,2026-12-02 10:00:00,",
        "O6,P1,40,40,paid,false,2026-12-02 23:50:00,2026-12-03 00:05:00",
    ]
    .join("\n")
        + "\n"
}
