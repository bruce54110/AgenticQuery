mod metric_query_support;

use agentic_query::semantic::ModelFile;
use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use metric_query_support::{setup_orders_conn, time_model};
use serde_json::{Value, json};

fn assert_guard_err(
    model: &ModelFile,
    req: Value,
    code: &str,
    path: Option<&str>,
) -> agentic_query::semantic::metric_query::MetricQueryError {
    let err = compile_metric_query(model, &req).expect_err("expected guardrail rejection");
    assert_eq!(err.code_str(), code, "req={req}, err={err}");
    assert_eq!(err.path(), path, "req={req}, err={err}");
    assert!(!err.retryable());
    err
}

#[test]
fn us2_require_time_range_enforced_with_key_presence_semantics() {
    let model = time_model(true);
    let conn = setup_orders_conn();
    assert_guard_err(
        &model,
        json!({"metrics":["total_order_count"]}),
        "TIME_RANGE_REQUIRED",
        Some("time_range"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["total_order_count"],"dimensions":["product_id"]}),
        "TIME_RANGE_REQUIRED",
        Some("time_range"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["total_order_count"],"time_range":null}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"time_field":"paid_at"}),
        "TIME_RANGE_REQUIRED",
        Some("time_range"),
    );

    let ok = execute_metric_query(
        &conn,
        &model,
        &json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
    )
    .expect("time_range provided on required model executes");
    assert_eq!(ok.rows.len(), 1);

    let opt_model = time_model(false);
    assert_guard_err(
        &opt_model,
        json!({"metrics":["order_amount"],"time_field":"paid_at"}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );
}

#[test]
fn us2_time_span_90_vs_91_days_and_max_1_day() {
    let model = time_model(true);
    let conn = setup_orders_conn();
    let ok90 = execute_metric_query(
        &conn,
        &model,
        &json!({
            "metrics":["cash_received"],
            "time_field":"paid_at",
            "time_range":{"start":"2026-01-01","end":"2026-03-31"}
        }),
    );
    assert!(
        ok90.is_ok(),
        "90 inclusive days within span=90 must pass: {:?}",
        ok90.err()
    );

    let err91 = assert_guard_err(
        &model,
        json!({
            "metrics":["cash_received"],
            "time_field":"paid_at",
            "time_range":{"start":"2026-01-01","end":"2026-04-01"}
        }),
        "TIME_RANGE_EXCEEDS_LIMIT",
        Some("time_range"),
    );
    assert_eq!(err91.details()["span_days"], json!(91));
    assert_eq!(err91.details()["max_time_span_days"], json!(90));

    let mut m1 = time_model(true);
    m1.trust.max_time_span_days = 1;
    assert!(compile_metric_query(
        &m1,
        &json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-01"}})
    )
    .is_ok());
    let e2 = assert_guard_err(
        &m1,
        json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
        "TIME_RANGE_EXCEEDS_LIMIT",
        Some("time_range"),
    );
    assert_eq!(e2.details()["span_days"], json!(2));

    // start > end 优先报 TIME_RANGE_INVALID。
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-05-10","end":"2026-01-01"}}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
}

#[test]
fn us2_timezone_whitelist_and_unsupported_timezone() {
    for tz in ["Asia/Shanghai", "UTC"] {
        let mut model = time_model(false);
        model.trust.timezone = tz.to_string();
        assert!(compile_metric_query(
            &model,
            &json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}})
        )
        .is_ok());
    }
    for bad_tz in ["America/New_York", "GMT+8", ""] {
        let mut model = time_model(false);
        model.trust.timezone = bad_tz.to_string();
        let err = assert_guard_err(
            &model,
            json!({"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
            "E_INVALID_QUERY",
            Some("trust.timezone"),
        );
        assert_eq!(err.details()["reason"], json!("unsupported_timezone"));
    }
}

fn model_with_sixth_metric() -> ModelFile {
    let mut model = time_model(false);
    let mut extra = model.datasets[0].metrics[0].clone();
    extra.name = "extra_metric".to_string();
    model.datasets[0].metrics.push(extra);
    model
}

#[test]
fn us2_metric_and_dimension_count_guardrails() {
    let model = model_with_sixth_metric();
    let six_metrics = json!({
        "metrics": ["order_amount","paid_amount","cash_received","paid_order_count","total_order_count","extra_metric"],
        "time_field": "created_at",
        "time_range": {"start":"2026-12-01","end":"2026-12-02"}
    });
    let e_m = assert_guard_err(&model, six_metrics, "E_INVALID_QUERY", Some("metrics"));
    assert_eq!(e_m.details()["reason"], json!("max_metrics_exceeded"));

    let ok5 = compile_metric_query(
        &model,
        &json!({
            "metrics": ["order_amount","paid_amount","cash_received","paid_order_count","total_order_count"],
            "time_field": "created_at",
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    );
    assert!(ok5.is_ok(), "exactly 5 metrics must pass: {:?}", ok5.err());

    let five_dims = json!({
        "metrics": ["total_order_count"],
        "dimensions": ["product_id", "status", "order_amount", "pay_amount", "order_id"]
    });
    let e_d = assert_guard_err(&model, five_dims, "E_INVALID_QUERY", Some("dimensions"));
    assert_eq!(e_d.details()["reason"], json!("max_dimensions_exceeded"));

    let ok4 = compile_metric_query(
        &model,
        &json!({
            "metrics": ["total_order_count"],
            "dimensions": ["product_id", "status", "order_amount", "pay_amount"]
        }),
    );
    assert!(
        ok4.is_ok(),
        "exactly 4 dimensions must pass: {:?}",
        ok4.err()
    );
}

#[test]
fn us2_filter_limit_guardrails_and_relative_time_keys_unchanged() {
    let model = time_model(false);
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"limit":201}),
        "E_INVALID_QUERY",
        Some("limit"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"limit":0}),
        "E_INVALID_QUERY",
        Some("limit"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[]}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    let arr1001: Vec<Value> = (0..1001).map(|i| json!(i)).collect();
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"in","value":arr1001}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    let arr1000: Vec<Value> = (0..1000).map(|i| json!(i)).collect();
    assert!(compile_metric_query(
        &model,
        &json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"in","value":arr1000}]})
    )
    .is_ok());

    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"last_days":7}),
        "E_INVALID_QUERY",
        Some("last_days"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-12-01","end":"2026-12-02","last_days":7}}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
    assert_guard_err(
        &model,
        json!({"metrics":["order_amount"],"time_range":{"last_days":7}}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
}

#[test]
fn us2_fr011_six_step_priority_exact() {
    let m6 = model_with_sixth_metric();
    let six = json!([
        "order_amount",
        "paid_amount",
        "cash_received",
        "paid_order_count",
        "total_order_count",
        "extra_metric"
    ]);

    // 1. 结构/未知键 > 数量护栏
    let e1 = assert_guard_err(
        &m6,
        json!({"group_by":["x"],"metrics":six}),
        "E_INVALID_QUERY",
        Some("group_by"),
    );
    assert_eq!(e1.details()["unknown_key"], json!("group_by"));
    assert_guard_err(
        &m6,
        json!({"time_field":null,"metrics":six}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );

    // 2. 数量护栏 > 名称存在性
    let e2 = assert_guard_err(
        &m6,
        json!({"metrics":["not_exist_1","not_exist_2","not_exist_3","not_exist_4","not_exist_5","not_exist_6"]}),
        "E_INVALID_QUERY",
        Some("metrics"),
    );
    assert_eq!(e2.details()["reason"], json!("max_metrics_exceeded"));

    // 3. 名称/开放权限 > 时区 > 时间格式
    let mut m_tz = time_model(false);
    m_tz.trust.timezone = "Bad/Zone".to_string();
    assert_guard_err(
        &m_tz,
        json!({"metrics":["not_exist"],"time_range":null}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    assert_guard_err(
        &m_tz,
        json!({"metrics":["order_amount"],"filters":[{"field":"is_test","op":"eq","value":true}]}),
        "FIELD_NOT_EXPOSED",
        Some("filters[0].field"),
    );

    // 4. 时区 > 时间格式
    let e_tz = assert_guard_err(
        &m_tz,
        json!({"metrics":["order_amount"],"time_range":null}),
        "E_INVALID_QUERY",
        Some("trust.timezone"),
    );
    assert_eq!(e_tz.details()["reason"], json!("unsupported_timezone"));

    // 5. 跨度 > 选轴冲突；6. 跨度内进入选轴
    let m_clean = time_model(false);
    assert_guard_err(
        &m_clean,
        json!({"metrics":["order_amount","cash_received"],"time_range":{"start":"2026-01-01","end":"2026-04-01"}}),
        "TIME_RANGE_EXCEEDS_LIMIT",
        Some("time_range"),
    );
    assert_guard_err(
        &m_clean,
        json!({"metrics":["order_amount","cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-05"}}),
        "TIME_FIELD_AMBIGUOUS",
        Some("time_field"),
    );
}

#[test]
fn us2_guardrails_reject_before_any_sql_execution() {
    let mut model = model_with_sixth_metric();
    model.datasets[0].source = "missing_table_guardrail_xyz".to_string();
    let conn = setup_orders_conn();
    let six = json!([
        "order_amount",
        "paid_amount",
        "cash_received",
        "paid_order_count",
        "total_order_count",
        "extra_metric"
    ]);
    let invalid_requests = vec![
        json!(null),
        json!({"metrics":["order_amount"],"last_days":7}),
        json!({"metrics":["order_amount"],"time_range":{"last_days":7}}),
        json!({"metrics":six.clone()}),
        json!({"metrics":["order_amount"],"dimensions":["product_id","status","order_amount","pay_amount","order_id"]}),
        json!({"metrics":["order_amount"],"limit":999}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":(0..1001).map(|i| json!(i)).collect::<Vec<_>>()}]}),
        json!({"metrics":["order_amount"],"time_range":null}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-01-01","end":"2026-01-01","x":1}}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-02-30","end":"2026-03-02"}}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-03-05","end":"2026-03-02"}}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-01-01","end":"2026-04-01"}}),
        json!({"metrics":["order_amount","cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}),
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"time_field":"status"}),
        json!({"metrics":["order_amount"],"time_field":"paid_at"}),
    ];
    for req in invalid_requests {
        let c_err = compile_metric_query(&model, &req).expect_err("compile rejects guardrail");
        assert_ne!(c_err.code_str(), "QUERY_EXECUTION_FAILED", "{req}");
        let e_err =
            execute_metric_query(&conn, &model, &req).expect_err("execute rejects preflight");
        assert_eq!(e_err.code_str(), c_err.code_str(), "{req}");
        assert_eq!(e_err.path(), c_err.path(), "{req}");
    }

    // 非支持时区同样零执行
    model.trust.timezone = "Bad/Zone".to_string();
    let tz_err =
        execute_metric_query(&conn, &model, &json!({"metrics":["order_amount"]})).unwrap_err();
    assert_eq!(tz_err.details()["reason"], json!("unsupported_timezone"));
}
