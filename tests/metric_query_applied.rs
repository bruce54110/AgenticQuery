mod metric_query_support;

use std::collections::BTreeMap;

use agentic_query::semantic::FilterOpKind;
use agentic_query::semantic::metric_query::{MetricQueryResult, execute_metric_query};
use metric_query_support::{filter_param, set_orders_policy, setup_orders_conn, time_model};
use serde_json::{Value, json};

fn result_validator() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/metric-query-result.schema.json"
    ))
    .unwrap();
    jsonschema::validator_for(&schema).expect("result schema compiles")
}

#[test]
fn us3_result_envelope_and_applied_pass_json_schema() {
    let validator = result_validator();
    let conn = setup_orders_conn();

    let m_opt = time_model(false);
    let m_req = time_model(true);
    let cases = [
        (
            &m_opt,
            json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
        ),
        (
            &m_opt,
            json!({"metrics":["cash_received","order_amount"],"time_field":"created_at","time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
        ),
        (
            &m_opt,
            json!({"metrics":["cash_received"],"dimensions":["product_id"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"limit":2}),
        ),
        (&m_opt, json!({"metrics":["cash_received"]})),
        (
            &m_req,
            json!({"metrics":["total_order_count"],"dimensions":["status"],"time_range":{"start":"2026-12-01","end":"2026-12-05"},"sort":[{"by":"total_order_count","order":"desc"}]}),
        ),
    ];
    for (model, req) in cases {
        let result: MetricQueryResult =
            execute_metric_query(&conn, model, &req).expect("query runs");
        let j = serde_json::to_value(&result).unwrap();
        let keys: std::collections::BTreeSet<String> =
            j.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            ["model", "columns", "rows", "row_count", "applied"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(j["model"], json!("sales_demo"));
        assert!(validator.is_valid(&j), "schema rejects result: {j}");
        assert_eq!(j["row_count"].as_u64(), Some(result.rows.len() as u64));
        assert_eq!(
            j["rows"].as_array().unwrap().len() as u64,
            j["row_count"].as_u64().unwrap()
        );
    }
}

#[test]
fn us3_applied_time_fields_and_by_dataset_exact() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let r = execute_metric_query(
        &conn,
        &model,
        &json!({
            "metrics": ["cash_received", "paid_amount"],
            "dimensions": ["product_id"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    )
    .unwrap();

    assert_eq!(r.model, "sales_demo");
    assert_eq!(
        r.columns,
        vec!["product_id", "cash_received", "paid_amount"]
    );
    assert_eq!(
        r.applied.metrics,
        BTreeMap::from([
            ("cash_received".to_string(), "实收金额".to_string()),
            ("paid_amount".to_string(), "支付成交额".to_string()),
        ])
    );
    assert_eq!(r.applied.dimensions, vec!["product_id"]);
    let time = r.applied.time.as_ref().expect("time applied present");
    assert_eq!(time.start_date, "2026-12-01");
    assert_eq!(time.end_date, "2026-12-02");
    assert_eq!(
        time.by_dataset,
        BTreeMap::from([("orders".to_string(), "paid_at".to_string())])
    );
    assert_eq!(r.applied.limit, 50);

    let r2 = execute_metric_query(
        &conn,
        &model,
        &json!({
            "metrics": ["cash_received"],
            "dimensions": ["product_id"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"},
            "limit": 1
        }),
    )
    .unwrap();
    assert_eq!(r2.applied.limit, 1);
    assert!(r2.rows.len() <= 1);
    assert_eq!(r2.row_count, r2.rows.len() as u64);
}

#[test]
fn us3_no_time_window_applied_time_serializes_as_null() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let r = execute_metric_query(&conn, &model, &json!({"metrics":["cash_received"]})).unwrap();
    assert_eq!(r.applied.time, None);
    let j = serde_json::to_value(&r).unwrap();
    assert!(j["applied"].as_object().unwrap().contains_key("time"));
    assert_eq!(j["applied"]["time"], Value::Null);
    assert_eq!(j["applied"]["limit"], json!(50));
    assert_eq!(j["applied"]["dimensions"], json!([]));
}

#[test]
fn us3_fixed_filters_summary_exact_format_matrix() {
    let mut model = time_model(false);
    model.trust.fixed_filters = vec![
        filter_param("is_test", FilterOpKind::Eq, json!(false)),
        filter_param("status", FilterOpKind::Eq, json!("paid")),
        filter_param("status", FilterOpKind::Ne, json!("closed")),
        filter_param("order_amount", FilterOpKind::Gt, json!(10)),
        filter_param("order_amount", FilterOpKind::Gte, json!(20)),
        filter_param("pay_amount", FilterOpKind::Lt, json!(500)),
        filter_param("pay_amount", FilterOpKind::Lte, json!(400)),
        filter_param("status", FilterOpKind::In, json!(["paid", "settled"])),
        filter_param("paid_at", FilterOpKind::IsNull, Value::Null),
        filter_param("status", FilterOpKind::Eq, json!("it's")),
    ];
    // 请求 filters 与内部 policy 不应混入 fixed_filters_summary。
    set_orders_policy(
        &mut model,
        vec![filter_param("product_id", FilterOpKind::Eq, json!("P9"))],
    );
    let conn = setup_orders_conn();
    let r = execute_metric_query(
        &conn,
        &model,
        &json!({
            "metrics": ["total_order_count"],
            "filters": [{"field": "product_id", "op": "eq", "value": "P1"}]
        }),
    )
    .unwrap();
    assert_eq!(
        r.applied.fixed_filters_summary,
        vec![
            "is_test = false",
            "status = 'paid'",
            "status != 'closed'",
            "order_amount > 10",
            "order_amount >= 20",
            "pay_amount < 500",
            "pay_amount <= 400",
            "status in ('paid', 'settled')",
            "paid_at is null",
            "status = 'it''s'",
        ]
    );

    let mut empty_model = time_model(false);
    empty_model.trust.fixed_filters.clear();
    let r_empty = execute_metric_query(
        &conn,
        &empty_model,
        &json!({"metrics":["total_order_count"]}),
    )
    .unwrap();
    assert!(r_empty.applied.fixed_filters_summary.is_empty());
}

#[test]
fn us3_no_physical_table_or_column_leakage_and_hidden_default_time_field_q1() {
    let mut model = time_model(false);
    model.datasets[0].source = "physical_orders_tbl_999".to_string();
    for f in &mut model.datasets[0].fields {
        if f.name == "is_test" {
            f.expression = "secret_test_col".to_string();
        }
        if f.name == "created_at" {
            f.expression = "secret_ts_col".to_string();
        }
    }
    for m in &mut model.datasets[0].metrics {
        if m.name == "order_amount" {
            m.time_field = Some("created_at".to_string());
        }
    }
    for f in &mut model.datasets[0].fields {
        if f.name == "created_at" {
            f.exposed = false;
        }
    }

    let conn = setup_orders_conn();
    conn.execute_batch(
        r#"
        ALTER TABLE orders RENAME TO physical_orders_tbl_999;
        ALTER TABLE physical_orders_tbl_999 RENAME COLUMN is_test TO secret_test_col;
        ALTER TABLE physical_orders_tbl_999 RENAME COLUMN created_at TO secret_ts_col;
        "#,
    )
    .unwrap();

    let result = execute_metric_query(
        &conn,
        &model,
        &json!({
            "metrics": ["order_amount"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    )
    .expect("internal default hidden timestamp field works (Q1)");

    assert_eq!(
        result.applied.time.as_ref().unwrap().by_dataset["orders"],
        "created_at"
    );
    let j = serde_json::to_value(&result).unwrap();
    assert!(result_validator().is_valid(&j));
    let text = serde_json::to_string(&result).unwrap();
    for forbidden in [
        "physical_orders_tbl_999",
        "secret_test_col",
        "secret_ts_col",
    ] {
        assert!(
            !text.contains(forbidden),
            "leaked physical identifier {forbidden}: {text}"
        );
    }
}
