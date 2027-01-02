#![allow(dead_code)]

use agentic_query::semantic::{ModelFile, parse_model};
use duckdb::Connection;
use serde_json::{Value, json};

/// 返回 04 标准主表 `orders` + 维表 `products` 一跳关联的合法模型 YAML。
pub fn join_model_yaml() -> String {
    r#"
name: sales_demo
description: Stage 04 canonical orders + products model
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
      - {name: order_amount, label: 下单成交额, expression: SUM(order_amount), time_field: created_at}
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
      - {name: total_order_count, label: 总订单数, expression: COUNT(*), time_field: created_at}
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
  require_time_range: false
  max_time_span_days: 90
  default_limit: 50
  max_limit: 200
  fixed_filters:
    - {field: is_test, op: eq, value: false}
"#
    .to_string()
}

/// 加载并返回已通过 01 校验的 04 标准模型。
pub fn join_model() -> ModelFile {
    parse_model(&join_model_yaml()).expect("04 join model must be valid")
}

/// 返回 README 5.3 标准 6 行订单的 CSV 文本（`O5` 的 `paid_at` 为空单元格表示 NULL）。
pub fn orders_csv() -> String {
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

/// 在真实内存 DuckDB 上建 `orders` 与含两条完全重复 `P1` 的 `products` 表并装入标准数据。
pub fn setup_join_conn() -> Connection {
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
            paid_at TIMESTAMP
        );
        INSERT INTO orders VALUES
            ('O1', 'P1', 100, 100, 'paid',    false, TIMESTAMP '2026-12-01 10:00:00', TIMESTAMP '2026-12-01 10:05:00'),
            ('O2', 'P1', 200, 200, 'paid',    false, TIMESTAMP '2026-12-01 11:00:00', TIMESTAMP '2026-12-01 11:05:00'),
            ('O3', 'P2', 50,  50,  'paid',    true,  TIMESTAMP '2026-12-01 12:00:00', TIMESTAMP '2026-12-01 12:05:00'),
            ('O4', 'P3', 80,  80,  'settled', false, TIMESTAMP '2026-12-02 09:00:00', TIMESTAMP '2026-12-02 09:05:00'),
            ('O5', 'P2', 60,  0,   'created', false, TIMESTAMP '2026-12-02 10:00:00', NULL),
            ('O6', 'P1', 40,  40,  'paid',    false, TIMESTAMP '2026-12-02 23:50:00', TIMESTAMP '2026-12-03 00:05:00');
        CREATE TABLE products (product_id VARCHAR, name VARCHAR, category VARCHAR);
        INSERT INTO products VALUES
            ('P1', '机械键盘', '数码'),
            ('P1', '机械键盘', '数码'),
            ('P2', '降噪耳机', '数码'),
            ('P3', '保温杯', '家居');
        "#,
    )
    .expect("seed join tables");
    conn
}

/// 返回 04 验收统一时间窗 `2026-12-01` 至 `2026-12-02`。
pub fn paid_window() -> Value {
    json!({"start": "2026-12-01", "end": "2026-12-02"})
}

/// 返回含两条完全相同 `P1` 行的 `products` CSV 文本。
pub fn products_csv_dup() -> String {
    "product_id,name,category\nP1,机械键盘,数码\nP1,机械键盘,数码\nP2,降噪耳机,数码\nP3,保温杯,家居\n".to_string()
}

/// 判断 JSON 值是否为数值且与期望值在误差范围内相等。
pub fn value_is_num(v: &Value, expected: f64) -> bool {
    v.is_number() && (v.as_f64().unwrap_or(f64::NAN) - expected).abs() < 1e-9
}
