mod metric_join_support;

use std::collections::BTreeMap;

use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use agentic_query::semantic::{
    DataType, FieldDef, FilterOpKind, FilterParam, ModelFile, ModelPolicy,
};
use metric_join_support::{join_model, paid_window, setup_join_conn, value_is_num};
use serde_json::{Value, json};

fn fp(field: &str, op: FilterOpKind, value: Value) -> FilterParam {
    FilterParam {
        field: field.to_string(),
        op,
        value,
    }
}

fn set_policy(model: &mut ModelFile, dataset_filters: Vec<(&str, Vec<FilterParam>)>) {
    model.policy = Some(ModelPolicy {
        label: None,
        dataset_filters: dataset_filters
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect::<BTreeMap<_, _>>(),
    });
}

fn base_time_req() -> Value {
    json!({
        "metrics": ["paid_amount"],
        "time_range": paid_window(),
        "time_field": "paid_at"
    })
}

fn find_group_val<'a>(
    r: &'a agentic_query::semantic::metric_query::MetricQueryResult,
    key: &str,
    col: usize,
) -> Option<&'a Value> {
    r.rows
        .iter()
        .find(|row| row[0] == Value::String(key.to_string()))
        .map(|row| &row[col])
}

#[test]
fn us2_filter_by_dim_field_with_and_without_dimensions() {
    let model = join_model();
    let conn = setup_join_conn();

    let mut req1 = base_time_req();
    req1["dimensions"] = json!(["products.category"]);
    req1["filters"] = json!([{"field": "products.name", "op": "eq", "value": "机械键盘"}]);
    let r1 = execute_metric_query(&conn, &model, &req1).expect("dim filter grouped query runs");
    assert_eq!(r1.rows.len(), 1, "only 数码 group expected: {:?}", r1.rows);
    assert_eq!(r1.rows[0][0], json!("数码"));
    assert!(value_is_num(&r1.rows[0][1], 300.0));

    let mut req2 = base_time_req();
    req2["dimensions"] = json!([]);
    req2["filters"] = json!([{"field": "products.name", "op": "eq", "value": "机械键盘"}]);
    let r2 = execute_metric_query(&conn, &model, &req2).expect("dim filter ungrouped query runs");
    assert_eq!(r2.columns, vec!["paid_amount"]);
    assert_eq!(r2.applied.dimensions, Vec::<String>::new());
    assert_eq!(r2.rows.len(), 1);
    assert_eq!(r2.rows[0].len(), 1);
    assert!(
        value_is_num(&r2.rows[0][0], 300.0),
        "global sum with dim filter must dedup to 300 not 600"
    );

    let c = compile_metric_query(&model, &req2).unwrap();
    let upper = c.sql.to_uppercase();
    assert!(upper.contains("LEFT JOIN"));
    assert!(upper.contains("WHERE"));
}

#[test]
fn us2_unmatched_px_falls_into_null_group_with_nulls_last() {
    let model = join_model();
    let conn = setup_join_conn();
    conn.execute_batch(
        "INSERT INTO orders VALUES ('OX', 'PX', 50, 50, 'paid', false, TIMESTAMP '2026-12-01 14:00:00', TIMESTAMP '2026-12-01 15:00:00');",
    )
    .unwrap();

    let mut req = base_time_req();
    req["dimensions"] = json!(["products.category"]);
    let r = execute_metric_query(&conn, &model, &req).unwrap();
    assert_eq!(
        r.rows.len(),
        3,
        "数码, 家居, null group expected: {:?}",
        r.rows
    );
    assert!(value_is_num(find_group_val(&r, "数码", 1).unwrap(), 300.0));
    assert!(value_is_num(find_group_val(&r, "家居", 1).unwrap(), 80.0));
    let last = r.rows.last().unwrap();
    assert_eq!(
        last[0],
        Value::Null,
        "NULL group should sort last: {:?}",
        r.rows
    );
    assert!(value_is_num(&last[1], 50.0));
}

#[test]
fn us2_is_null_filter_on_dim_finds_unmatched_facts() {
    let model = join_model();
    let conn = setup_join_conn();
    conn.execute_batch(
        "INSERT INTO orders VALUES ('OX', 'PX', 50, 50, 'paid', false, TIMESTAMP '2026-12-01 14:00:00', TIMESTAMP '2026-12-01 15:00:00');",
    )
    .unwrap();

    for f in [
        json!({"field":"products.category","op":"is_null"}),
        json!({"field":"products.category","op":"is_null","value":null}),
    ] {
        let req = json!({
            "metrics": ["total_order_count"],
            "time_range": paid_window(),
            "time_field": "paid_at",
            "filters": [f]
        });
        let r = execute_metric_query(&conn, &model, &req).unwrap();
        assert_eq!(r.rows.len(), 1);
        assert!(
            value_is_num(&r.rows[0][0], 1.0),
            "only PX unmatched row expected: {:?}",
            r.rows
        );
    }

    let zero_req = json!({
        "metrics": ["total_order_count"],
        "time_range": paid_window(),
        "time_field": "paid_at",
        "filters": [{"field": "products.name", "op": "eq", "value": "不存在的商品"}]
    });
    let z = execute_metric_query(&conn, &model, &zero_req).unwrap();
    assert!(value_is_num(&z.rows[0][0], 0.0));
}

#[test]
fn us2_sort_by_dim_string_and_deterministic_order() {
    let model = join_model();
    let conn = setup_join_conn();
    let req = json!({
        "metrics": ["paid_amount"],
        "dimensions": ["products.category"],
        "time_range": paid_window(),
        "time_field": "paid_at",
        "sort": [{"by": "products.category", "order": "desc"}]
    });
    let compiled = compile_metric_query(&model, &req).unwrap();
    assert!(
        compiled.sql.contains("ORDER BY 1 DESC NULLS LAST"),
        "{}",
        compiled.sql
    );

    let r1 = execute_metric_query(&conn, &model, &req).unwrap();
    let keys: Vec<&str> = r1.rows.iter().map(|row| row[0].as_str().unwrap()).collect();
    let mut sorted_keys = keys.clone();
    sorted_keys.sort();
    sorted_keys.reverse();
    assert_eq!(keys, sorted_keys);

    let metric_sort_req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["products.category"],
        "time_range": paid_window(),
        "time_field": "paid_at",
        "sort": [{"by": "cash_received", "order": "desc"}]
    });
    let first = execute_metric_query(&conn, &model, &metric_sort_req).unwrap();
    for _ in 0..20 {
        let next = execute_metric_query(&conn, &model, &metric_sort_req).unwrap();
        assert_eq!(next, first);
    }

    let bad_sort = json!({
        "metrics": ["paid_amount"],
        "dimensions": ["products.category"],
        "time_range": paid_window(),
        "time_field": "paid_at",
        "sort": [{"by": "products.name"}]
    });
    let err = compile_metric_query(&model, &bad_sort).unwrap_err();
    assert_eq!(err.code_str(), "E_INVALID_QUERY");
    assert_eq!(err.path(), Some("sort[0].by"));
}

#[test]
fn us2_hidden_dim_field_rejected_everywhere_without_phys_leak() {
    let mut model = join_model();
    model.datasets[1].fields.push(FieldDef {
        name: "internal_code".to_string(),
        expression: "secret_dim_col".to_string(),
        datatype: DataType::String,
        exposed: false,
    });

    let cases = [
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.internal_code"],"time_range":paid_window(),"time_field":"paid_at"}),
            Some("dimensions[0]"),
        ),
        (
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.internal_code","op":"eq","value":"x"}],"time_range":paid_window(),"time_field":"paid_at"}),
            Some("filters[0].field"),
        ),
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.internal_code"}],"time_range":paid_window(),"time_field":"paid_at"}),
            Some("sort[0].by"),
        ),
    ];
    for (req, expected_path) in cases {
        let err =
            compile_metric_query(&model, &req).expect_err("hidden dim field must be rejected");
        assert_eq!(err.code_str(), "FIELD_NOT_EXPOSED");
        assert_eq!(err.path(), expected_path);
        assert!(!err.to_string().contains("secret_dim_col"));
        assert!(!err.details().to_string().contains("secret_dim_col"));
    }

    let unknown_dim = json!({"metrics":["paid_amount"],"dimensions":["products.not_exist"],"time_range":paid_window(),"time_field":"paid_at"});
    let err = compile_metric_query(&model, &unknown_dim).unwrap_err();
    assert_eq!(err.code_str(), "E_NAME_NOT_FOUND");
    assert_eq!(err.path(), Some("dimensions[0]"));
}

#[test]
fn us2_dim_value_type_matrix_and_timestamp_filter_boundary() {
    let mut model = join_model();
    model.datasets[1].fields.push(FieldDef {
        name: "prod_ts".to_string(),
        expression: "prod_ts".to_string(),
        datatype: DataType::Timestamp,
        exposed: true,
    });
    let conn = setup_join_conn();
    conn.execute_batch(
        "ALTER TABLE products ADD COLUMN prod_ts TIMESTAMP; UPDATE products SET prod_ts = TIMESTAMP '2026-11-30 08:00:00' WHERE product_id = 'P1';",
    )
    .unwrap();

    let bad_str_val = json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"eq","value":10}],"time_range":paid_window(),"time_field":"paid_at"});
    let err = compile_metric_query(&model, &bad_str_val).unwrap_err();
    assert_eq!(err.code_str(), "E_INVALID_QUERY");
    assert_eq!(err.path(), Some("filters[0].value"));

    for f in [
        json!({"field":"products.prod_ts","op":"eq","value":"2026-11-30 08:00:00"}),
        json!({"field":"products.prod_ts","op":"is_null"}),
    ] {
        let req = json!({"metrics":["paid_amount"],"filters":[f],"time_range":paid_window(),"time_field":"paid_at"});
        let err = compile_metric_query(&model, &req).unwrap_err();
        assert_eq!(err.code_str(), "E_INVALID_QUERY");
        assert_eq!(err.path(), Some("filters[0]"));
        assert_eq!(
            err.details()["reason"],
            json!("timestamp_filter_unsupported")
        );
    }

    let group_ts = json!({"metrics":["total_order_count"],"dimensions":["products.prod_ts"],"time_range":paid_window(),"time_field":"paid_at"});
    let r = execute_metric_query(&conn, &model, &group_ts).expect("timestamp dim grouping allowed");
    let has_expected_str = r
        .rows
        .iter()
        .any(|row| row[0].as_str() == Some("2026-11-30 08:00:00"));
    assert!(
        has_expected_str,
        "expected formatted timestamp string dim value: {:?}",
        r.rows
    );
}

#[test]
fn us2_policy_on_joined_dim_rejected_but_unused_dim_policy_ignored() {
    let conn = setup_join_conn();

    let mut m1 = join_model();
    set_policy(
        &mut m1,
        vec![(
            "products",
            vec![fp("product_id", FilterOpKind::Eq, json!("P1"))],
        )],
    );
    let dim_req = json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":paid_window(),"time_field":"paid_at"});
    let err =
        execute_metric_query(&conn, &m1, &dim_req).expect_err("policy on joined dim must reject");
    assert_eq!(err.code_str(), "POLICY_UNSUPPORTED");
    assert_eq!(err.path(), Some("policy.dataset_filters"));
    assert_eq!(
        err.details()["reason"],
        json!("policy_on_dimension_unsupported")
    );
    assert_eq!(err.details()["dataset"], json!("products"));

    let main_only_req = json!({"metrics":["paid_amount"],"dimensions":["product_id"]});
    assert!(
        execute_metric_query(&conn, &m1, &main_only_req).is_ok(),
        "policy on unused dim must not block main-only query"
    );

    // 主事实自身非空 policy 继续注入源内层且不被维表分组绕过。
    let mut m2 = join_model();
    set_policy(
        &mut m2,
        vec![(
            "orders",
            vec![fp("product_id", FilterOpKind::Eq, json!("P1"))],
        )],
    );
    let r2 = execute_metric_query(&conn, &m2, &dim_req).unwrap();
    assert_eq!(
        r2.rows.len(),
        1,
        "only P1 (数码) group after main policy: {:?}",
        r2.rows
    );
    assert_eq!(r2.rows[0][0], json!("数码"));
    assert!(value_is_num(&r2.rows[0][1], 300.0));
}

#[test]
fn us2_preflight_errors_never_touch_missing_physical_tables() {
    let mut model = join_model();
    model.datasets[0].source = "missing_main_tbl_xyz".to_string();
    model.datasets[1].source = "missing_dim_tbl_xyz".to_string();
    model.datasets[1].fields.push(FieldDef {
        name: "secret_f".to_string(),
        expression: "secret_col_f".to_string(),
        datatype: DataType::String,
        exposed: false,
    });
    let mut m_policy = model.clone();
    set_policy(
        &mut m_policy,
        vec![(
            "products",
            vec![fp("product_id", FilterOpKind::Eq, json!("P1"))],
        )],
    );
    let conn = setup_join_conn();

    let cases = [
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"filters":[{"field":"products.internal_f","op":"eq","value":"x"}],"time_range":paid_window(),"time_field":"paid_at"}),
            "E_NAME_NOT_FOUND",
        ),
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"filters":[{"field":"products.secret_f","op":"eq","value":"x"}],"time_range":paid_window(),"time_field":"paid_at"}),
            "FIELD_NOT_EXPOSED",
        ),
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.secret_f"}],"time_range":paid_window(),"time_field":"paid_at"}),
            "FIELD_NOT_EXPOSED",
        ),
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.unrequested"}],"time_range":paid_window(),"time_field":"paid_at"}),
            "E_INVALID_QUERY",
        ),
        (
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"filters":[{"field":"products.name","op":"eq","value":10}],"time_range":paid_window(),"time_field":"paid_at"}),
            "E_INVALID_QUERY",
        ),
    ];
    for (req, expected) in cases {
        let ce = compile_metric_query(&model, &req).unwrap_err();
        assert_eq!(ce.code_str(), expected, "{req}: {ce}");
        assert_ne!(ce.code_str(), "QUERY_EXECUTION_FAILED");
        let ee = execute_metric_query(&conn, &model, &req).unwrap_err();
        assert_eq!(ee.code_str(), ce.code_str());
        assert_eq!(ee.path(), ce.path());
    }

    let pol_req = json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":paid_window(),"time_field":"paid_at"});
    assert_eq!(
        compile_metric_query(&m_policy, &pol_req)
            .unwrap_err()
            .code_str(),
        "POLICY_UNSUPPORTED"
    );
    assert_eq!(
        execute_metric_query(&conn, &m_policy, &pol_req)
            .unwrap_err()
            .code_str(),
        "POLICY_UNSUPPORTED"
    );
}
