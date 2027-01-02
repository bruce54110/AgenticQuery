mod metric_query_support;

use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use agentic_query::semantic::{FieldDef, FilterOpKind, MetricDef};
use metric_query_support::{
    base_model, filter_param, metric_map, row_val, set_orders_policy, setup_orders_conn,
    value_json_eq_num,
};
use serde_json::{Value, json};

#[test]
fn us1_three_metrics_total_matches_hand_calc() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({"metrics": ["order_amount", "paid_amount", "cash_received"]});
    let result = execute_metric_query(&conn, &model, &req).expect("valid query executes");
    assert_eq!(
        result.columns,
        vec!["order_amount", "paid_amount", "cash_received"]
    );
    assert_eq!(result.rows.len(), 1);
    for (col, expected) in [(0, 480.0), (1, 420.0), (2, 340.0)] {
        assert!(value_json_eq_num(row_val(&result, 0, col), expected));
    }
}

#[test]
fn us1_metric_filter_preserves_groups() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({"metrics": ["cash_received"], "dimensions": ["product_id"]});
    let result = execute_metric_query(&conn, &model, &req).expect("valid grouped query executes");
    assert_eq!(result.columns, vec!["product_id", "cash_received"]);
    assert_eq!(result.rows.len(), 3);
    let map = metric_map(&result);
    assert_eq!(map.len(), 3);
    assert!(value_json_eq_num(&map["P1"], 340.0));
    assert_eq!(map["P2"], Value::Null);
    assert_eq!(map["P3"], Value::Null);
}

#[test]
fn us1_fixed_filter_cannot_be_overridden() {
    let mut model = base_model();
    // 本场景验证模型底线过滤不可被请求覆盖（字段开放权限在 US2 独立验证）。
    for f in &mut model.datasets[0].fields {
        if f.name == "is_test" {
            f.exposed = true;
        }
    }
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["total_order_count"],
        "filters": [{"field": "is_test", "op": "eq", "value": true}]
    });
    let result = execute_metric_query(&conn, &model, &req).expect("query executes");
    assert_eq!(result.rows.len(), 1);
    assert!(value_json_eq_num(row_val(&result, 0, 0), 0.0));
}

#[test]
fn us1_request_status_in_filter() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["order_amount"],
        "filters": [{"field": "status", "op": "in", "value": ["paid"]}]
    });
    let result = execute_metric_query(&conn, &model, &req).expect("query executes");
    assert_eq!(result.rows.len(), 1);
    assert!(value_json_eq_num(row_val(&result, 0, 0), 340.0));
}

#[test]
fn us1_multiple_distinct_filters_and_compound_metric() {
    let mut model = base_model();
    model.datasets[0].metrics.push(MetricDef {
        name: "multi_agg".to_string(),
        label: "多过滤相加".to_string(),
        description: String::new(),
        expression: "COALESCE(SUM(pay_amount) FILTER (WHERE status = 'paid'), 0) + COALESCE(SUM(pay_amount) FILTER (WHERE status = 'settled'), 0)".to_string(),
        additivity: None,
        time_field: None,
    });
    model.datasets[0].metrics.push(MetricDef {
        name: "combo".to_string(),
        label: "过滤比值".to_string(),
        description: String::new(),
        expression: "SUM(pay_amount) FILTER (WHERE status IN ('paid','settled')) / NULLIF(COUNT(pay_amount) FILTER (WHERE status = 'paid'), 0)".to_string(),
        additivity: None,
        time_field: None,
    });
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["multi_agg", "combo"],
        "filters": [{"field": "product_id", "op": "eq", "value": "P1"}]
    });
    let result = execute_metric_query(&conn, &model, &req).expect("query executes");
    assert_eq!(result.rows.len(), 1);
    assert!(value_json_eq_num(row_val(&result, 0, 0), 340.0));
    assert!(value_json_eq_num(row_val(&result, 0, 1), 340.0 / 3.0));
}

#[test]
fn us1_field_scalar_mapping_and_physical_source_column() {
    let mut model = base_model();
    model.datasets[0].fields.push(FieldDef {
        name: "pay_half_plus".to_string(),
        expression: "pay_amount / 2 + 1".to_string(),
        datatype: agentic_query::semantic::DataType::Number,
        exposed: true,
    });
    model.datasets[0].metrics.push(MetricDef {
        name: "sum_pay_half_plus".to_string(),
        label: "算术映射求和".to_string(),
        description: String::new(),
        expression: "SUM(pay_half_plus)".to_string(),
        additivity: None,
        time_field: None,
    });
    model.datasets[0].metrics.push(MetricDef {
        name: "direct_phys".to_string(),
        label: "物理列直引".to_string(),
        description: String::new(),
        expression: "SUM(source.pay_amount) FILTER (WHERE source.status = 'paid')".to_string(),
        additivity: None,
        time_field: None,
    });
    let conn = setup_orders_conn();
    let req = json!({"metrics": ["sum_pay_half_plus", "direct_phys"]});
    let result = execute_metric_query(&conn, &model, &req).expect("query executes");
    // 非测试行 pay_amount: 100+200+80+0+40 = 420 -> /2 = 210，5 行每行 +1 => 215。
    assert!(value_json_eq_num(row_val(&result, 0, 0), 215.0));
    assert!(value_json_eq_num(row_val(&result, 0, 1), 340.0));
}

#[test]
fn us1_policy_injected_innermost_and_unbypassable() {
    let mut model = base_model();
    set_orders_policy(
        &mut model,
        vec![filter_param("product_id", FilterOpKind::Eq, json!("P1"))],
    );
    let conn = setup_orders_conn();

    let req_plain = json!({"metrics": ["order_amount"]});
    let r1 = execute_metric_query(&conn, &model, &req_plain).expect("policy query executes");
    assert!(value_json_eq_num(row_val(&r1, 0, 0), 340.0));

    let req_conflict = json!({
        "metrics": ["total_order_count"],
        "filters": [{"field": "product_id", "op": "eq", "value": "P3"}]
    });
    let r2 = execute_metric_query(&conn, &model, &req_conflict).expect("conflict query executes");
    assert_eq!(r2.rows.len(), 1);
    assert!(value_json_eq_num(row_val(&r2, 0, 0), 0.0));

    // 行权限引用 exposed:false 的内部字段同样合法注入。
    set_orders_policy(
        &mut model,
        vec![filter_param("is_test", FilterOpKind::Eq, json!(false))],
    );
    let r3 = execute_metric_query(&conn, &model, &req_plain).expect("hidden policy field works");
    assert!(value_json_eq_num(row_val(&r3, 0, 0), 480.0));
}

#[test]
fn us1_ungrouped_empty_vs_grouped_empty_semantics() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req_ungrouped = json!({
        "metrics": ["total_order_count", "order_amount"],
        "filters": [{"field": "order_amount", "op": "gt", "value": 99999}]
    });
    let r1 =
        execute_metric_query(&conn, &model, &req_ungrouped).expect("ungrouped empty query runs");
    assert_eq!(r1.rows.len(), 1);
    assert!(value_json_eq_num(row_val(&r1, 0, 0), 0.0));
    assert_eq!(row_val(&r1, 0, 1), &Value::Null);

    let req_grouped = json!({
        "metrics": ["total_order_count"],
        "dimensions": ["product_id"],
        "filters": [{"field": "order_amount", "op": "gt", "value": 99999}]
    });
    let r2 = execute_metric_query(&conn, &model, &req_grouped).expect("grouped empty query runs");
    assert!(r2.rows.is_empty());
}

#[test]
fn us1_execution_error_preserves_duckdb_source_and_invalid_never_executes() {
    let mut model = base_model();
    model.datasets[0].source = "definitely_missing_table_xyz".to_string();
    let conn = setup_orders_conn();
    let req = json!({"metrics": ["total_order_count"]});
    let err = execute_metric_query(&conn, &model, &req).expect_err("missing table must fail");
    assert_eq!(err.code_str(), "QUERY_EXECUTION_FAILED");
    assert!(std::error::Error::source(&err).is_some());
    assert!(
        std::error::Error::source(&err)
            .unwrap()
            .downcast_ref::<duckdb::Error>()
            .is_some()
    );

    let bad_req = json!({"metrics": ["not_exist_metric"]});
    let err2 = execute_metric_query(&conn, &model, &bad_req).expect_err("invalid metric rejected");
    assert_eq!(err2.code_str(), "E_NAME_NOT_FOUND");
}

#[test]
fn us3_sort_by_metric_desc_limit_and_nulls_last() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req_top = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "sort": [{"by": "cash_received", "order": "desc"}],
        "limit": 1
    });
    let r_top = execute_metric_query(&conn, &model, &req_top).unwrap();
    assert_eq!(r_top.rows.len(), 1);
    assert_eq!(r_top.rows[0][0], json!("P1"));
    assert!(value_json_eq_num(&r_top.rows[0][1], 340.0));

    let req_all = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "sort": [{"by": "cash_received", "order": "desc"}],
        "limit": 10
    });
    let r_all = execute_metric_query(&conn, &model, &req_all).unwrap();
    assert_eq!(r_all.rows.len(), 3);
    assert_eq!(r_all.rows[0][0], json!("P1"));
    assert_eq!(r_all.rows[1][0], json!("P2"));
    assert_eq!(r_all.rows[2][0], json!("P3"));
    assert_eq!(r_all.rows[1][1], Value::Null);
    assert_eq!(r_all.rows[2][1], Value::Null);
}

#[test]
fn us3_deterministic_order_20_runs_identical() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "sort": [{"by": "cash_received", "order": "desc"}]
    });
    let first = execute_metric_query(&conn, &model, &req).unwrap();
    for _ in 0..20 {
        let next = execute_metric_query(&conn, &model, &req).unwrap();
        assert_eq!(next, first);
    }
}

#[test]
fn us3_trust_default_and_max_limit_enforced() {
    let mut model = base_model();
    model.trust.default_limit = 2;
    model.trust.max_limit = 3;
    let conn = setup_orders_conn();
    // 用暴露的 status 字段制造非测试下 3 组或结合多维度制造 >3 组：product_id 非测试为 3 组，
    // 直接用 status 分组（非测试有 paid、settled、created 3 组），再插入一行非测试新状态制造第 4 组。
    conn.execute_batch("INSERT INTO orders VALUES ('O7', 'P4', 10, 10, 'refunded', false, TIMESTAMP '2026-12-05 10:00:00', TIMESTAMP '2026-12-05 10:05:00', 'x');").unwrap();
    let req_default = json!({"metrics":["order_amount"],"dimensions":["status"]});
    let r1 = execute_metric_query(&conn, &model, &req_default).unwrap();
    assert_eq!(r1.rows.len(), 2, "default_limit=2 applies");

    let req_max = json!({"metrics":["order_amount"],"dimensions":["status"],"limit":3});
    let r2 = execute_metric_query(&conn, &model, &req_max).unwrap();
    assert_eq!(r2.rows.len(), 3);

    let req_over = json!({"metrics":["order_amount"],"dimensions":["status"],"limit":4});
    let err = execute_metric_query(&conn, &model, &req_over).unwrap_err();
    assert_eq!(err.code_str(), "E_INVALID_QUERY");
}

#[test]
fn us3_timestamp_dimension_string_format() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["total_order_count"],
        "dimensions": ["created_at"],
        "sort": [{"by": "created_at", "order": "asc"}]
    });
    let result = execute_metric_query(&conn, &model, &req).unwrap();
    assert_eq!(
        result.rows.len(),
        5,
        "5 distinct non-test created_at groups"
    );
    for row in &result.rows {
        let s = row[0].as_str().expect("timestamp dimension is string");
        assert!(s.starts_with("2026-12-"), "{s}");
        assert!(!s.contains('T') && !s.contains('Z'), "{s}");
        assert_eq!(s.len(), 19, "{s}");
    }
    assert_eq!(result.rows[0][0], json!("2026-12-01 10:00:00"));
}

#[test]
fn us3_output_only_requested_columns_in_order() {
    let model = base_model();
    let conn = setup_orders_conn();
    let result = execute_metric_query(
        &conn,
        &model,
        &json!({"metrics":["cash_received"],"dimensions":["product_id"]}),
    )
    .unwrap();
    assert_eq!(result.columns, vec!["product_id", "cash_received"]);
    assert!(result.rows.iter().all(|r| r.len() == 2));
    let ser = serde_json::to_value(&result).unwrap();
    let s = ser.to_string();
    assert!(
        !result
            .columns
            .iter()
            .any(|c| c == "is_test" || c == "order_id")
    );
    assert!(!s.contains("extra_note"));

    let rev = execute_metric_query(
        &conn,
        &model,
        &json!({"metrics":["order_amount","cash_received"]}),
    )
    .unwrap();
    assert_eq!(rev.columns, vec!["order_amount", "cash_received"]);
}

#[test]
fn us2_at_least_10_sql_injection_payloads_all_bound_safely() {
    let model = base_model();
    let conn = setup_orders_conn();
    let payloads = [
        "paid' OR '1'='1",
        "paid' OR '1'='1' --",
        "'; DROP TABLE orders; --",
        "x'); DROP TABLE orders; --",
        "1' UNION SELECT NULL--",
        "paid' /* comment */ OR '1'='1",
        "' OR 1=1#",
        "\\' OR \\'1\\'=\\'1",
        "paid'; TRUNCATE TABLE orders; --",
        "' OR product_id <> '",
    ];
    for payload in payloads {
        let req = json!({
            "metrics": ["total_order_count"],
            "dimensions": ["product_id"],
            "filters": [{"field": "status", "op": "eq", "value": payload}]
        });
        let compiled = compile_metric_query(&model, &req).expect("compiles safely");
        assert!(
            !compiled.sql.contains(payload),
            "payload leaked into SQL text"
        );
        let result = execute_metric_query(&conn, &model, &req).expect("binds as data and executes");
        assert!(
            result.rows.is_empty(),
            "must return 0 groups for unknown status {payload}"
        );
    }
}
