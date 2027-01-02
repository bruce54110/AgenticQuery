mod metric_query_support;

use agentic_query::model::BoundValue;
use agentic_query::semantic::ModelFile;
use agentic_query::semantic::metric_query::{
    MetricQueryResult, compile_metric_query, execute_metric_query,
};
use metric_query_support::{normalize_ws, setup_orders_conn, time_model};
use serde_json::{Value, json};

fn exec_ok(model: &ModelFile, conn: &duckdb::Connection, req: Value) -> MetricQueryResult {
    execute_metric_query(conn, model, &req).unwrap_or_else(|e| {
        panic!(
            "expected query to succeed for {req}, got error {e} (details={})",
            e.details()
        )
    })
}

fn assert_err_code(model: &ModelFile, req: Value, code: &str, path: Option<&str>) {
    let err = compile_metric_query(model, &req).expect_err("expected validation error");
    assert_eq!(err.code_str(), code, "req={req}, err={err}");
    assert_eq!(err.path(), path, "req={req}, err={err}");
    assert!(!err.retryable());
}

fn only_num(result: &MetricQueryResult) -> f64 {
    assert_eq!(result.rows.len(), 1, "expected 1 row: {:?}", result.rows);
    assert_eq!(result.rows[0].len(), 1);
    let v = &result.rows[0][0];
    assert!(v.is_number(), "expected JSON number, got {v}");
    v.as_f64().unwrap_or(f64::NAN)
}

#[test]
fn us1_default_paid_time_axis_totals_300_and_380() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let req = json!({
        "metrics": ["cash_received", "paid_amount"],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
    });
    let r = exec_ok(&model, &conn, req);
    assert_eq!(r.columns, vec!["cash_received", "paid_amount"]);
    assert_eq!(r.rows.len(), 1);
    assert!((r.rows[0][0].as_f64().unwrap() - 300.0).abs() < 1e-9);
    assert!((r.rows[0][1].as_f64().unwrap() - 380.0).abs() < 1e-9);
}

#[test]
fn us1_single_day_boundary_and_explicit_created_axis() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let r1 = exec_ok(
        &model,
        &conn,
        json!({
            "metrics": ["cash_received"],
            "time_range": {"start": "2026-12-02", "end": "2026-12-02"}
        }),
    );
    assert_eq!(r1.rows.len(), 1);
    assert_eq!(r1.rows[0][0], Value::Null);

    let r2 = exec_ok(
        &model,
        &conn,
        json!({
            "metrics": ["order_amount"],
            "time_field": "created_at",
            "time_range": {"start": "2026-12-02", "end": "2026-12-02"}
        }),
    );
    assert!((only_num(&r2) - 180.0).abs() < 1e-9);
}

#[test]
fn us1_same_window_different_time_axes_380_vs_480() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let base = |tf: &str| {
        json!({
            "metrics": ["order_amount"],
            "time_field": tf,
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        })
    };
    assert!((only_num(&exec_ok(&model, &conn, base("paid_at"))) - 380.0).abs() < 1e-9);
    assert!((only_num(&exec_ok(&model, &conn, base("created_at"))) - 480.0).abs() < 1e-9);
}

#[test]
fn us1_ambiguous_metric_defaults_and_explicit_resolution() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    let bad = json!({
        "metrics": ["order_amount", "cash_received"],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
    });
    assert_err_code(&model, bad, "TIME_FIELD_AMBIGUOUS", Some("time_field"));

    let ok = exec_ok(
        &model,
        &conn,
        json!({
            "metrics": ["order_amount", "cash_received"],
            "time_field": "paid_at",
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    );
    assert!((ok.rows[0][0].as_f64().unwrap() - 380.0).abs() < 1e-9);
    assert!((ok.rows[0][1].as_f64().unwrap() - 300.0).abs() < 1e-9);
}

#[test]
fn us1_time_axis_priority_fallback_chain_and_q1_hidden_default() {
    let conn = setup_orders_conn();
    let tr = json!({"start": "2026-12-01", "end": "2026-12-02"});

    // 显式覆盖共同默认：cash_received 共同默认 paid_at（300），显式 created_at 时应为 340（含 O6）。
    let mut m = time_model(false);
    let r_override = exec_ok(
        &m,
        &conn,
        json!({
            "metrics": ["cash_received", "paid_amount"],
            "time_field": "created_at",
            "time_range": tr
        }),
    );
    assert!((r_override.rows[0][0].as_f64().unwrap() - 340.0).abs() < 1e-9);

    // 显式错误分支。
    assert_err_code(
        &m,
        json!({"metrics":["order_amount"],"time_field":"not_exist_ts","time_range":tr}),
        "E_NAME_NOT_FOUND",
        Some("time_field"),
    );
    assert_err_code(
        &m,
        json!({"metrics":["order_amount"],"time_field":"is_test","time_range":tr}),
        "FIELD_NOT_EXPOSED",
        Some("time_field"),
    );
    assert_err_code(
        &m,
        json!({"metrics":["order_amount"],"time_field":"status","time_range":tr}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );
    m.datasets[0].fields.iter_mut().for_each(|f| {
        if f.name == "created_at" {
            f.exposed = false;
        }
    });
    assert_err_code(
        &m,
        json!({"metrics":["order_amount"],"time_field":"created_at","time_range":tr}),
        "FIELD_NOT_EXPOSED",
        Some("time_field"),
    );

    // Q1：内部默认（指标共同默认 created_at）允许 exposed=false，正常执行成功。
    let r_hidden_default = exec_ok(
        &m,
        &conn,
        json!({
            "metrics": ["order_amount"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    );
    assert!((only_num(&r_hidden_default) - 480.0).abs() < 1e-9);

    // 部分设默认部分缺失：order_amount 有 created_at，total_order_count 置 None → TIME_FIELD_AMBIGUOUS。
    let mut m_partial = time_model(false);
    for metric in &mut m_partial.datasets[0].metrics {
        if metric.name == "total_order_count" {
            metric.time_field = None;
        }
    }
    assert_err_code(
        &m_partial,
        json!({
            "metrics": ["order_amount", "total_order_count"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
        "TIME_FIELD_AMBIGUOUS",
        Some("time_field"),
    );

    // 全未设默认回退：dataset.time_field (created_at) → trust.primary_time_field (paid_at) → TIME_FIELD_REQUIRED。
    let mut m_fb = time_model(false);
    for metric in &mut m_fb.datasets[0].metrics {
        if metric.name == "total_order_count" {
            metric.time_field = None;
        }
    }
    m_fb.datasets[0].time_field = Some("created_at".to_string());
    m_fb.trust.primary_time_field = Some("paid_at".to_string());
    let day_tr = json!({"start": "2026-12-02", "end": "2026-12-02"});
    let r_fb1 = exec_ok(
        &m_fb,
        &conn,
        json!({"metrics":["total_order_count"],"time_range":day_tr}),
    );
    assert!(
        (only_num(&r_fb1) - 3.0).abs() < 1e-9,
        "dataset.time_field created_at 下应为 3 行"
    );

    m_fb.datasets[0].time_field = None;
    let r_fb2 = exec_ok(
        &m_fb,
        &conn,
        json!({"metrics":["total_order_count"],"time_range":day_tr}),
    );
    assert!(
        (only_num(&r_fb2) - 1.0).abs() < 1e-9,
        "primary_time_field paid_at 下应为 1 行"
    );

    m_fb.trust.primary_time_field = None;
    assert_err_code(
        &m_fb,
        json!({"metrics":["total_order_count"],"time_range":day_tr}),
        "TIME_FIELD_REQUIRED",
        Some("time_range"),
    );

    // 手工构造默认回退字段为非 timestamp 时返回 E_INVALID_QUERY 不 panic。
    m_fb.datasets[0].time_field = Some("status".to_string());
    assert_err_code(
        &m_fb,
        json!({"metrics":["total_order_count"],"time_range":day_tr}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );
}

#[test]
fn us1_exact_boundary_instants_and_null_rows() {
    let model = time_model(false);
    let conn = setup_orders_conn();
    conn.execute_batch(
        r#"
        DELETE FROM orders;
        INSERT INTO orders (order_id, product_id, order_amount, pay_amount, status, is_test, created_at, paid_at) VALUES
            ('B1', 'P1', 1, 1, 'paid', false, TIMESTAMP '2026-12-01 00:00:00', TIMESTAMP '2026-12-01 00:00:00'),
            ('B2', 'P1', 2, 2, 'paid', false, TIMESTAMP '2026-12-02 23:59:59', TIMESTAMP '2026-12-02 23:59:59'),
            ('B3', 'P1', 4, 4, 'paid', false, TIMESTAMP '2026-12-03 00:00:00', TIMESTAMP '2026-12-03 00:00:00'),
            ('B4', 'P1', 8, 8, 'paid', false, TIMESTAMP '2026-12-01 12:00:00', NULL);
        "#,
    )
    .unwrap();
    let r = exec_ok(
        &model,
        &conn,
        json!({
            "metrics": ["cash_received"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        }),
    );
    assert!(
        (only_num(&r) - 3.0).abs() < 1e-9,
        "start 整点与 end 当天 23:59:59 计入，右开整点与 NULL 排除"
    );
}

#[test]
fn us1_leap_year_and_month_rollover_bounds_in_compiled_params() {
    let model = time_model(false);
    for (day, expected_excl) in [
        ("2028-02-28", "2028-02-29 00:00:00"),
        ("2028-02-29", "2028-03-01 00:00:00"),
        ("2026-02-28", "2026-03-01 00:00:00"),
        ("2026-12-31", "2027-01-01 00:00:00"),
        ("2026-01-31", "2026-02-01 00:00:00"),
    ] {
        let req = json!({
            "metrics": ["order_amount"],
            "time_field": "paid_at",
            "time_range": {"start": day, "end": day}
        });
        let compiled = compile_metric_query(&model, &req).expect("valid single day compiles");
        assert!(
            compiled
                .params
                .contains(&BoundValue::Text(format!("{day} 00:00:00")))
        );
        assert!(
            compiled
                .params
                .contains(&BoundValue::Text(expected_excl.to_string())),
            "{day} expected exclusive {expected_excl}, params={:?}",
            compiled.params
        );
    }

    let conn = setup_orders_conn();
    conn.execute_batch(
        r#"
        DELETE FROM orders;
        INSERT INTO orders (order_id, product_id, order_amount, pay_amount, status, is_test, created_at, paid_at) VALUES
            ('L1', 'P1', 10, 10, 'paid', false, TIMESTAMP '2028-02-28 12:00:00', TIMESTAMP '2028-02-28 23:59:59'),
            ('L2', 'P1', 20, 20, 'paid', false, TIMESTAMP '2028-02-29 12:00:00', TIMESTAMP '2028-02-29 12:00:00'),
            ('L3', 'P1', 40, 40, 'paid', false, TIMESTAMP '2028-03-01 12:00:00', TIMESTAMP '2028-03-01 00:00:00');
        "#,
    )
    .unwrap();
    let q = |start: &str, end: &str| json!({"metrics":["cash_received"],"time_range":{"start":start,"end":end}});
    assert!((only_num(&exec_ok(&model, &conn, q("2028-02-28", "2028-02-28"))) - 10.0).abs() < 1e-9);
    assert!((only_num(&exec_ok(&model, &conn, q("2028-02-29", "2028-02-29"))) - 20.0).abs() < 1e-9);
    assert!((only_num(&exec_ok(&model, &conn, q("2028-02-28", "2028-02-29"))) - 30.0).abs() < 1e-9);
}

#[test]
fn us1_session_timezone_independence() {
    let conn = setup_orders_conn();
    for model_tz in ["Asia/Shanghai", "UTC"] {
        let mut model = time_model(false);
        model.trust.timezone = model_tz.to_string();
        let req = json!({
            "metrics": ["cash_received", "paid_amount"],
            "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
        });
        let baseline = exec_ok(&model, &conn, req.clone());
        for session_tz in ["UTC", "America/New_York", "Asia/Shanghai"] {
            conn.execute_batch(&format!("SET TimeZone = '{session_tz}';"))
                .unwrap();
            let got = exec_ok(&model, &conn, req.clone());
            assert_eq!(
                got.rows, baseline.rows,
                "session tz {session_tz} must not affect results"
            );
        }
        assert!((baseline.rows[0][0].as_f64().unwrap() - 300.0).abs() < 1e-9);
    }
}

#[test]
fn us1_invalid_time_range_formats_and_paths() {
    let model = time_model(false);
    for bad_tr in [
        Value::Null,
        json!([]),
        json!({}),
        json!({"start": "2026-12-01"}),
        json!({"start": "2026-12-01", "end": "2026-12-02", "last_days": 7}),
        json!({"start": "2026-12-01", "end": "2026-12-02", "unit": "day"}),
        json!({"last_days": 7}),
    ] {
        assert_err_code(
            &model,
            json!({"metrics":["order_amount"],"time_range":bad_tr}),
            "TIME_RANGE_INVALID",
            Some("time_range"),
        );
    }
    for bad_start in [
        json!("2026-1-5"),
        json!("2026/01/05"),
        json!("2026-02-30"),
        json!("2026-13-01"),
        json!(1),
    ] {
        assert_err_code(
            &model,
            json!({"metrics":["order_amount"],"time_range":{"start":bad_start,"end":"2026-12-05"}}),
            "TIME_RANGE_INVALID",
            Some("time_range.start"),
        );
    }
    for bad_end in [json!("2026-2-05"), json!("2026-02-30")] {
        assert_err_code(
            &model,
            json!({"metrics":["order_amount"],"time_range":{"start":"2026-02-01","end":bad_end}}),
            "TIME_RANGE_INVALID",
            Some("time_range.end"),
        );
    }
    assert_err_code(
        &model,
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-12-03","end":"2026-12-02"}}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );

    for bad_tf in [json!(null), json!(123), json!(false), json!("")] {
        assert_err_code(
            &model,
            json!({"metrics":["order_amount"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"time_field":bad_tf}),
            "E_INVALID_QUERY",
            Some("time_field"),
        );
    }

    let mut missing_table_model = model.clone();
    missing_table_model.datasets[0].source = "missing_time_table_xyz".to_string();
    let conn = setup_orders_conn();
    let bad_req =
        json!({"metrics":["order_amount"],"time_range":{"start":"2026-02-30","end":"2026-03-01"}});
    let exec_err = execute_metric_query(&conn, &missing_table_model, &bad_req).unwrap_err();
    assert_eq!(exec_err.code_str(), "TIME_RANGE_INVALID");
    assert_eq!(exec_err.path(), Some("time_range.start"));
}

#[test]
fn us1_dry_run_sql_contains_time_bounds_in_inner_where() {
    let model = time_model(false);
    let req = json!({
        "metrics": ["cash_received"],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
    });
    let compiled = compile_metric_query(&model, &req).expect("compiles with time range");
    let sql = normalize_ws(&compiled.sql);
    let base_end = sql.find(") AS base").expect("base subquery");
    let head = &sql[..base_end];
    assert!(
        head.contains("\"paid_at\""),
        "time field pushed into inner WHERE: {sql}"
    );
    assert!(
        head.contains("CAST(? AS TIMESTAMP)"),
        "timestamp cast param in inner WHERE: {sql}"
    );
    assert!(sql.matches('?').count() == compiled.params.len());

    let start_bound = BoundValue::Text("2026-12-01 00:00:00".to_string());
    let end_bound = BoundValue::Text("2026-12-03 00:00:00".to_string());
    let s_pos = compiled
        .params
        .iter()
        .position(|p| *p == start_bound)
        .expect("start bound param");
    let e_pos = compiled
        .params
        .iter()
        .position(|p| *p == end_bound)
        .expect("end bound param");
    assert_eq!(
        e_pos,
        s_pos + 1,
        "start and end params adjacent in SQL ? order: {:?}",
        compiled.params
    );
    assert!(
        !sql.contains("2026-12-01"),
        "date literal must not be interpolated into SQL"
    );
}

#[test]
fn us1_boundary_matrix_20_plus_checks() {
    let model = time_model(false);
    // 24 组跨月、跨年、闰年、闰日、单日、首尾相接边界用例（48 个边界字符串断言）。
    let cases = [
        ("2026-01-01", "2026-01-01", "2026-01-02 00:00:00"),
        ("2026-01-31", "2026-01-31", "2026-02-01 00:00:00"),
        ("2026-01-31", "2026-02-01", "2026-02-02 00:00:00"),
        ("2026-02-01", "2026-02-28", "2026-03-01 00:00:00"),
        ("2026-02-28", "2026-02-28", "2026-03-01 00:00:00"),
        ("2026-03-31", "2026-03-31", "2026-04-01 00:00:00"),
        ("2026-04-30", "2026-04-30", "2026-05-01 00:00:00"),
        ("2026-12-01", "2026-12-31", "2027-01-01 00:00:00"),
        ("2026-12-31", "2026-12-31", "2027-01-01 00:00:00"),
        ("2027-01-01", "2027-01-01", "2027-01-02 00:00:00"),
        ("2028-01-31", "2028-01-31", "2028-02-01 00:00:00"),
        ("2028-02-01", "2028-02-28", "2028-02-29 00:00:00"),
        ("2028-02-27", "2028-02-28", "2028-02-29 00:00:00"),
        ("2028-02-28", "2028-02-28", "2028-02-29 00:00:00"),
        ("2028-02-28", "2028-02-29", "2028-03-01 00:00:00"),
        ("2028-02-29", "2028-02-29", "2028-03-01 00:00:00"),
        ("2028-02-29", "2028-03-01", "2028-03-02 00:00:00"),
        ("2028-03-01", "2028-03-01", "2028-03-02 00:00:00"),
        ("2028-12-30", "2028-12-31", "2029-01-01 00:00:00"),
        ("2028-12-31", "2028-12-31", "2029-01-01 00:00:00"),
        ("2026-05-09", "2026-05-10", "2026-05-11 00:00:00"),
        ("2026-06-29", "2026-06-30", "2026-07-01 00:00:00"),
        ("2026-11-30", "2026-12-01", "2026-12-02 00:00:00"),
        ("2026-12-30", "2026-12-31", "2027-01-01 00:00:00"),
    ];
    assert_eq!(cases.len(), 24);
    for (start, end, expected_excl) in cases {
        let req = json!({
            "metrics": ["order_amount"],
            "time_field": "created_at",
            "time_range": {"start": start, "end": end}
        });
        let compiled = compile_metric_query(&model, &req).expect("boundary date range compiles");
        let expected_start = BoundValue::Text(format!("{start} 00:00:00"));
        let expected_end = BoundValue::Text(expected_excl.to_string());
        assert!(
            compiled.params.contains(&expected_start),
            "missing start bound for {start}"
        );
        assert!(
            compiled.params.contains(&expected_end),
            "missing exclusive end for {end}"
        );
    }
}

#[test]
fn us1_time_axis_priority_matrix_14_cases() {
    use agentic_query::semantic::metric_query::execute_metric_query;
    let conn = setup_orders_conn();

    struct Case {
        label: &'static str,
        adjust: fn(&mut ModelFile),
        req: Value,
        expected_code: Option<&'static str>,
        expected_axis: Option<&'static str>,
    }

    let tr = || json!({"start": "2026-12-01", "end": "2026-12-02"});
    let cases = vec![
        Case {
            label: "explicit paid_at",
            adjust: |_| {},
            req: json!({"metrics":["order_amount"],"time_field":"paid_at","time_range":tr()}),
            expected_code: None,
            expected_axis: Some("paid_at"),
        },
        Case {
            label: "explicit overrides common default",
            adjust: |_| {},
            req: json!({"metrics":["cash_received","paid_amount"],"time_field":"created_at","time_range":tr()}),
            expected_code: None,
            expected_axis: Some("created_at"),
        },
        Case {
            label: "explicit unknown field",
            adjust: |_| {},
            req: json!({"metrics":["order_amount"],"time_field":"ghost_ts","time_range":tr()}),
            expected_code: Some("E_NAME_NOT_FOUND"),
            expected_axis: None,
        },
        Case {
            label: "explicit hidden timestamp",
            adjust: |m| {
                for f in &mut m.datasets[0].fields {
                    if f.name == "created_at" {
                        f.exposed = false;
                    }
                }
            },
            req: json!({"metrics":["order_amount"],"time_field":"created_at","time_range":tr()}),
            expected_code: Some("FIELD_NOT_EXPOSED"),
            expected_axis: None,
        },
        Case {
            label: "explicit non-timestamp field",
            adjust: |_| {},
            req: json!({"metrics":["order_amount"],"time_field":"status","time_range":tr()}),
            expected_code: Some("E_INVALID_QUERY"),
            expected_axis: None,
        },
        Case {
            label: "common metric default paid_at",
            adjust: |_| {},
            req: json!({"metrics":["cash_received","paid_amount"],"time_range":tr()}),
            expected_code: None,
            expected_axis: Some("paid_at"),
        },
        Case {
            label: "internal common default allows hidden field",
            adjust: |m| {
                for f in &mut m.datasets[0].fields {
                    if f.name == "created_at" {
                        f.exposed = false;
                    }
                }
            },
            req: json!({"metrics":["order_amount"],"time_range":tr()}),
            expected_code: None,
            expected_axis: Some("created_at"),
        },
        Case {
            label: "two metrics different defaults",
            adjust: |_| {},
            req: json!({"metrics":["order_amount","cash_received"],"time_range":tr()}),
            expected_code: Some("TIME_FIELD_AMBIGUOUS"),
            expected_axis: None,
        },
        Case {
            label: "partial default missing",
            adjust: |m| {
                for mm in &mut m.datasets[0].metrics {
                    if mm.name == "total_order_count" {
                        mm.time_field = None;
                    }
                }
            },
            req: json!({"metrics":["order_amount","total_order_count"],"time_range":tr()}),
            expected_code: Some("TIME_FIELD_AMBIGUOUS"),
            expected_axis: None,
        },
        Case {
            label: "fallback to dataset.time_field",
            adjust: |m| {
                for mm in &mut m.datasets[0].metrics {
                    if mm.name == "total_order_count" {
                        mm.time_field = None;
                    }
                }
                m.datasets[0].time_field = Some("created_at".into());
                m.trust.primary_time_field = Some("paid_at".into());
            },
            req: json!({"metrics":["total_order_count"],"time_range":tr()}),
            expected_code: None,
            expected_axis: Some("created_at"),
        },
        Case {
            label: "fallback to primary_time_field",
            adjust: |m| {
                for mm in &mut m.datasets[0].metrics {
                    if mm.name == "total_order_count" {
                        mm.time_field = None;
                    }
                }
                m.datasets[0].time_field = None;
                m.trust.primary_time_field = Some("paid_at".into());
            },
            req: json!({"metrics":["total_order_count"],"time_range":tr()}),
            expected_code: None,
            expected_axis: Some("paid_at"),
        },
        Case {
            label: "no default anywhere",
            adjust: |m| {
                for mm in &mut m.datasets[0].metrics {
                    mm.time_field = None;
                }
                m.datasets[0].time_field = None;
                m.trust.primary_time_field = None;
            },
            req: json!({"metrics":["total_order_count"],"time_range":tr()}),
            expected_code: Some("TIME_FIELD_REQUIRED"),
            expected_axis: None,
        },
        Case {
            label: "fallback non-timestamp candidate",
            adjust: |m| {
                for mm in &mut m.datasets[0].metrics {
                    if mm.name == "total_order_count" {
                        mm.time_field = None;
                    }
                }
                m.datasets[0].time_field = Some("status".into());
            },
            req: json!({"metrics":["total_order_count"],"time_range":tr()}),
            expected_code: Some("E_INVALID_QUERY"),
            expected_axis: None,
        },
        Case {
            label: "unsupported timezone blocks before time range",
            adjust: |m| {
                m.trust.timezone = "Europe/Berlin".into();
            },
            req: json!({"metrics":["total_order_count"],"time_range":tr()}),
            expected_code: Some("E_INVALID_QUERY"),
            expected_axis: None,
        },
    ];
    assert!(cases.len() >= 12);

    for c in cases {
        let mut model = time_model(false);
        (c.adjust)(&mut model);
        match execute_metric_query(&conn, &model, &c.req) {
            Ok(result) => {
                assert!(
                    c.expected_code.is_none(),
                    "case {} unexpectedly succeeded",
                    c.label
                );
                assert_eq!(
                    result
                        .applied
                        .time
                        .as_ref()
                        .map(|t| t.by_dataset["orders"].as_str()),
                    c.expected_axis,
                    "case {} selected axis mismatch",
                    c.label
                );
            }
            Err(err) => {
                assert_eq!(
                    Some(err.code_str()),
                    c.expected_code,
                    "case {} error mismatch: {err}",
                    c.label
                );
                assert!(!err.retryable());
            }
        }
    }
}
