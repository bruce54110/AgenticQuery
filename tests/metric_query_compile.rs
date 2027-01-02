mod metric_query_support;

use agentic_query::model::BoundValue;
use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use agentic_query::semantic::{FieldDef, FilterOpKind, MetricDef};
use metric_query_support::{
    base_model, filter_param, normalize_ws, row_val, set_orders_policy, setup_orders_conn,
    value_json_eq_num,
};
use serde_json::json;

#[test]
fn us1_compile_succeeds_without_database_or_existing_table() {
    let mut model = base_model();
    model.datasets[0].source = "definitely_missing_table_xyz".to_string();
    let req = json!({"metrics": ["cash_received"], "dimensions": ["product_id"]});
    let compiled = compile_metric_query(&model, &req).expect("dry-run compiles without db");
    assert_eq!(compiled.columns, vec!["product_id", "cash_received"]);
    assert!(compiled.sql.contains("\"definitely_missing_table_xyz\""));
    assert_eq!(compiled.sql.matches('?').count(), compiled.params.len());
}

#[test]
fn us1_three_layer_filter_positions_in_sql() {
    let model = base_model();
    let req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "filters": [{"field": "order_amount", "op": "gt", "value": 50}]
    });
    let compiled = compile_metric_query(&model, &req).expect("compiles");
    let sql = normalize_ws(&compiled.sql);
    let filter_pos = sql.find("FILTER (WHERE").expect("native FILTER present");
    let from_pos = sql
        .find("FROM (SELECT * FROM \"orders\"")
        .expect("inner source subquery");
    let base_end = sql.find(") AS base").expect("subquery alias base");
    assert!(filter_pos < from_pos && from_pos < base_end);
    let head = &sql[..base_end];
    let tail = &sql[base_end..];
    assert!(
        head.contains("\"is_test\""),
        "fixed filter inside inner WHERE: {sql}"
    );
    assert!(
        !head.contains("\"order_amount\""),
        "request filter must NOT be inner: {sql}"
    );
    assert!(
        tail.contains("WHERE") && tail.contains("\"order_amount\""),
        "request filter in outer WHERE: {sql}"
    );
    assert!(tail.contains("GROUP BY 1"), "group by positions: {sql}");
}

#[test]
fn us1_values_and_literals_bound_not_interpolated() {
    let model = base_model();
    let req = json!({
        "metrics": ["cash_received"],
        "filters": [
            {"field": "status", "op": "in", "value": ["paid' OR '1'='1", "REQ_SENTINEL_7788"]}
        ]
    });
    let compiled = compile_metric_query(&model, &req).expect("compiles");
    assert!(
        !compiled.sql.contains("paid"),
        "literal 'paid' must be bound: {}",
        compiled.sql
    );
    assert!(!compiled.sql.contains("REQ_SENTINEL_7788"));
    assert_eq!(compiled.sql.matches('?').count(), compiled.params.len());
    assert_eq!(
        compiled
            .params
            .iter()
            .filter(|p| matches!(p, BoundValue::Text(_)))
            .count(),
        3
    );
}

#[test]
fn us1_param_order_matches_sql_question_mark_order_with_sentinels() {
    let mut model = base_model();
    model.trust.fixed_filters = vec![filter_param("is_test", FilterOpKind::Eq, json!(false))];
    set_orders_policy(
        &mut model,
        vec![filter_param(
            "status",
            FilterOpKind::Eq,
            json!("POLICY_SENTINEL"),
        )],
    );
    let req = json!({
        "metrics": ["cash_received"],
        "filters": [{"field": "product_id", "op": "eq", "value": "REQ_FILTER_SENTINEL"}],
        "limit": 7
    });
    let compiled = compile_metric_query(&model, &req).expect("compiles");
    assert_eq!(
        compiled.params,
        vec![
            BoundValue::Text("paid".to_string()),
            BoundValue::Bool(false),
            BoundValue::Text("POLICY_SENTINEL".to_string()),
            BoundValue::Text("REQ_FILTER_SENTINEL".to_string()),
            BoundValue::Int(7),
        ]
    );
    assert_eq!(compiled.sql.matches('?').count(), 5);

    // 另用真实可命中的组合验证顺序绑定到 SQL 位置正确。
    set_orders_policy(
        &mut model,
        vec![filter_param("product_id", FilterOpKind::Eq, json!("P1"))],
    );
    let model2 = model;
    let req2 = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "filters": [{"field": "status", "op": "eq", "value": "paid"}]
    });
    let conn = setup_orders_conn();
    let r = execute_metric_query(&conn, &model2, &req2).expect("executes");
    assert_eq!(r.rows.len(), 1);
    assert_eq!(row_val(&r, 0, 0), &json!("P1"));
    assert!(value_json_eq_num(row_val(&r, 0, 1), 340.0));
}

#[test]
fn us1_group_by_positions_and_strict_outer_projection() {
    let model = base_model();
    let req = json!({"metrics": ["cash_received"], "dimensions": ["product_id", "status"]});
    let compiled = compile_metric_query(&model, &req).expect("compiles");
    let sql = normalize_ws(&compiled.sql);
    assert!(sql.contains("GROUP BY 1, 2"), "positions group by: {sql}");
    let select_part = sql.split(" FROM (").next().unwrap();
    assert!(select_part.contains("AS \"product_id\""));
    assert!(select_part.contains("AS \"status\""));
    assert!(select_part.contains("AS \"cash_received\""));
    assert!(!select_part.contains("\"is_test\""));
    assert!(!select_part.contains("\"order_id\""));
    assert!(!select_part.contains("extra_note"));

    let total = compile_metric_query(&model, &json!({"metrics": ["total_order_count"]})).unwrap();
    assert!(!normalize_ws(&total.sql).contains("GROUP BY"));
}

#[test]
fn us1_field_scalar_parentheses_preserve_precedence() {
    let mut model = base_model();
    model.datasets[0].fields.push(FieldDef {
        name: "half_plus".to_string(),
        expression: "pay_amount / 2 + 1".to_string(),
        datatype: agentic_query::semantic::DataType::Number,
        exposed: true,
    });
    model.datasets[0].metrics.push(MetricDef {
        name: "half_plus_sum".to_string(),
        label: "复合表达式求和".to_string(),
        description: String::new(),
        expression: "SUM(half_plus)".to_string(),
        additivity: None,
        time_field: None,
    });
    let req = json!({"metrics": ["half_plus_sum"]});
    let compiled = compile_metric_query(&model, &req).expect("compiles");
    assert_eq!(compiled.columns, vec!["half_plus_sum"]);
    let conn = setup_orders_conn();
    // 直接在引擎里执行编译产物验证参数顺序与运算优先级。
    let mut stmt = conn.prepare(&compiled.sql).unwrap();
    let mut rows = stmt
        .query(duckdb::params_from_iter(compiled.params.iter()))
        .unwrap();
    let row = rows.next().unwrap().unwrap();
    let got: f64 = row.get(0).unwrap();
    assert!((got - 215.0).abs() < 1e-9, "expected 215, got {got}");
}

#[test]
fn us3_explicit_sort_positions_and_nulls_last() {
    let model = base_model();
    let req1 = json!({
        "metrics": ["cash_received", "order_amount"],
        "dimensions": ["product_id"],
        "sort": [{"by": "cash_received", "order": "desc"}]
    });
    let c1 = compile_metric_query(&model, &req1).unwrap();
    let s1 = normalize_ws(&c1.sql);
    assert!(
        s1.contains("ORDER BY 2 DESC NULLS LAST, 1 ASC NULLS LAST"),
        "{s1}"
    );

    let req2 = json!({
        "metrics": ["order_amount"],
        "dimensions": ["product_id"],
        "sort": [{"by": "product_id", "order": "asc"}]
    });
    let c2 = compile_metric_query(&model, &req2).unwrap();
    let s2 = normalize_ws(&c2.sql);
    assert!(s2.contains("ORDER BY 1 ASC NULLS LAST"), "{s2}");
    assert!(
        !s2.contains("ORDER BY 1 ASC NULLS LAST, 1"),
        "dimension must not be duplicated in ORDER BY: {s2}"
    );
}

#[test]
fn us3_default_order_when_sort_empty_and_no_order_for_single_total() {
    let model = base_model();
    let c1 = compile_metric_query(
        &model,
        &json!({"metrics":["cash_received"],"dimensions":["product_id"]}),
    )
    .unwrap();
    assert!(normalize_ws(&c1.sql).contains("ORDER BY 1 ASC NULLS LAST"));

    let c2 = compile_metric_query(&model, &json!({"metrics":["cash_received"]})).unwrap();
    assert!(!normalize_ws(&c2.sql).contains("ORDER BY"));

    let c3 = compile_metric_query(
        &model,
        &json!({
            "metrics": ["order_amount", "cash_received"],
            "sort": [{"by": "order_amount", "order": "desc"}]
        }),
    )
    .unwrap();
    assert!(
        normalize_ws(&c3.sql).contains("ORDER BY 1 DESC NULLS LAST"),
        "{c3:?}"
    );
    assert!(!normalize_ws(&c3.sql).contains("GROUP BY"));
}

#[test]
fn us3_order_default_asc_and_limit_placeholder() {
    let model = base_model();
    let c = compile_metric_query(
        &model,
        &json!({
            "metrics": ["order_amount"],
            "sort": [{"by": "order_amount"}],
            "limit": 3
        }),
    )
    .unwrap();
    let sql = normalize_ws(&c.sql);
    assert!(sql.contains("ORDER BY 1 ASC NULLS LAST"), "{sql}");
    assert!(sql.ends_with("LIMIT ?"), "{sql}");
    assert_eq!(c.params.last(), Some(&BoundValue::Int(3)));
}

fn model_with_source(
    model: &agentic_query::semantic::ModelFile,
    source: &str,
) -> agentic_query::semantic::ModelFile {
    let mut m = model.clone();
    m.datasets[0].source = source.to_string();
    m
}

#[test]
fn us2_dry_run_compile_matches_execution_internal_compile_and_model_defense() {
    let model = base_model();
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["product_id"],
        "filters": [{"field": "order_amount", "op": "gte", "value": 60}],
        "sort": [{"by": "cash_received", "order": "desc"}],
        "limit": 3
    });
    let compiled = compile_metric_query(&model, &req).unwrap();
    let executed = execute_metric_query(&conn, &model, &req).unwrap();

    // 直接手工 prepare compiled.sql 并绑定 compiled.params 的结果与执行入口一致。
    let mut stmt = conn.prepare(&compiled.sql).unwrap();
    let mut cursor = stmt
        .query(duckdb::params_from_iter(compiled.params.iter()))
        .unwrap();
    let mut manual_rows = Vec::new();
    while let Some(row) = cursor.next().unwrap() {
        let a: Option<f64> = row.get(1).unwrap();
        let key: String = row.get(0).unwrap();
        let val = match a {
            Some(f) => json!(f),
            None => serde_json::Value::Null,
        };
        manual_rows.push(json!([key, val]));
    }
    assert_eq!(manual_rows.len(), executed.rows.len());
    for (manual, got) in manual_rows.iter().zip(executed.rows.iter()) {
        assert_eq!(manual[0], got[0]);
        if got[1].is_null() {
            assert!(manual[1].is_null());
        } else {
            assert!((manual[1].as_f64().unwrap() - got[1].as_f64().unwrap()).abs() < 1e-9);
        }
    }

    // 手工构造畸形 ModelFile 防御分支零 panic。
    let mut empty_ds = model.clone();
    empty_ds.datasets.clear();
    let e1 = compile_metric_query(&empty_ds, &req).unwrap_err();
    assert_eq!(e1.code_str(), "E_INVALID_QUERY");

    let spaced = model_with_source(&model, "bad segment.orders");
    assert!(compile_metric_query(&spaced, &json!({"metrics":["total_order_count"]})).is_ok());

    for bad_source in [
        "a..b",
        "orders.",
        ".orders",
        "",
        " a.orders",
        "a".repeat(129).as_str(),
    ] {
        let mut m = model.clone();
        m.datasets[0].source = bad_source.to_string();
        let err = compile_metric_query(&m, &json!({"metrics":["total_order_count"]})).unwrap_err();
        assert_eq!(err.code_str(), "E_INVALID_QUERY", "{bad_source}");
        assert_eq!(err.path(), Some("dataset.source"));
    }
}
