mod metric_query_support;

use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use metric_query_support::{base_model, non_exposed_message_blob, setup_orders_conn};
use serde_json::{Value, json};

fn assert_err(req: Value, expected_code: &str, expected_path: Option<&str>) {
    let model = base_model();
    let err = compile_metric_query(&model, &req)
        .expect_err(&format!("expected {expected_code}, got Ok for {req}"));
    assert_eq!(
        err.code_str(),
        expected_code,
        "req={req}, message={}, path={:?}",
        err.message(),
        err.path()
    );
    assert_eq!(err.path(), expected_path, "req={req}, err={err}");
    assert!(!err.retryable(), "validation errors must not be retryable");
}

#[test]
fn us2_non_object_and_unknown_top_level_keys_rejected() {
    for req in [json!(null), json!([]), json!("x"), json!(42)] {
        assert_err(req, "E_INVALID_QUERY", None);
    }
    assert_err(
        json!({"metrics":["total_order_count"],"group_by":["product_id"]}),
        "E_INVALID_QUERY",
        Some("group_by"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"limitt":10}),
        "E_INVALID_QUERY",
        Some("limitt"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"time_range":{"start":"2026-01-01"}}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"time_range":null}),
        "TIME_RANGE_INVALID",
        Some("time_range"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"time_field":"paid_at"}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"time_field":null}),
        "E_INVALID_QUERY",
        Some("time_field"),
    );
}

#[test]
fn us2_metrics_and_dimensions_structure_rules() {
    assert_err(json!({}), "E_INVALID_QUERY", Some("metrics"));
    assert_err(
        json!({"metrics":"order_amount"}),
        "E_INVALID_QUERY",
        Some("metrics"),
    );
    assert_err(json!({"metrics":[]}), "E_INVALID_QUERY", Some("metrics"));
    assert_err(
        json!({"metrics":[123]}),
        "E_INVALID_QUERY",
        Some("metrics[0]"),
    );
    assert_err(
        json!({"metrics":["order_amount","order_amount"]}),
        "E_INVALID_QUERY",
        Some("metrics"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"dimensions":"product_id"}),
        "E_INVALID_QUERY",
        Some("dimensions"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"dimensions":[true]}),
        "E_INVALID_QUERY",
        Some("dimensions[0]"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"dimensions":["product_id","product_id"]}),
        "E_INVALID_QUERY",
        Some("dimensions"),
    );
}

#[test]
fn us2_filters_structure_and_key_rules() {
    assert_err(
        json!({"metrics":["total_order_count"],"filters":"x"}),
        "E_INVALID_QUERY",
        Some("filters"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[1]}),
        "E_INVALID_QUERY",
        Some("filters[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":"status","op":"eq","value":"paid","extra":1}]}),
        "E_INVALID_QUERY",
        Some("filters[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"op":"eq","value":"paid"}]}),
        "E_INVALID_QUERY",
        Some("filters[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":"status","value":"paid"}]}),
        "E_INVALID_QUERY",
        Some("filters[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":1,"op":"eq"}]}),
        "E_INVALID_QUERY",
        Some("filters[0].field"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":"status","op":["eq"]}]}),
        "E_INVALID_QUERY",
        Some("filters[0].op"),
    );
}

#[test]
fn us2_sort_structure_rules() {
    assert_err(
        json!({"metrics":["total_order_count"],"sort":"x"}),
        "E_INVALID_QUERY",
        Some("sort"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"sort":[1]}),
        "E_INVALID_QUERY",
        Some("sort[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"sort":[{"by":"total_order_count","limit":1}]}),
        "E_INVALID_QUERY",
        Some("sort[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"sort":[{"order":"asc"}]}),
        "E_INVALID_QUERY",
        Some("sort[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"sort":[{"by":5}]}),
        "E_INVALID_QUERY",
        Some("sort[0].by"),
    );
}

#[test]
fn us2_unknown_metric_and_dimension_names() {
    assert_err(
        json!({"metrics":["not_exist_metric"]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    assert_err(
        json!({"metrics":["product_id"]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    assert_err(
        json!({"metrics":["not_exist_metric"]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    assert_err(
        json!({"metrics":["order_amount","not_exist_metric"]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[1]"),
    );
    // 只挂在其他数据集（products）上的指标 product_count 不属于 datasets[0]。
    assert_err(
        json!({"metrics":["product_count"]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"dimensions":["ghost_col"]}),
        "E_NAME_NOT_FOUND",
        Some("dimensions[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"dimensions":["category"]}),
        "E_NAME_NOT_FOUND",
        Some("dimensions[0]"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":"ghost_col","op":"eq","value":1}]}),
        "E_NAME_NOT_FOUND",
        Some("filters[0].field"),
    );
}

#[test]
fn us2_field_not_exposed_never_leaks_physical_expression() {
    let mut model = base_model();
    non_exposed_message_blob(&mut model, "secret_flag_col");

    for (req, expected_path) in [
        (
            json!({"metrics":["total_order_count"],"dimensions":["is_test"]}),
            "dimensions[0]",
        ),
        (
            json!({"metrics":["total_order_count"],"filters":[{"field":"is_test","op":"eq","value":false}]}),
            "filters[0].field",
        ),
    ] {
        let err = compile_metric_query(&model, &req).expect_err("must reject exposed=false field");
        assert_eq!(err.code_str(), "FIELD_NOT_EXPOSED");
        assert_eq!(err.path(), Some(expected_path), "{err}");
        assert!(
            !err.to_string().contains("secret_flag_col"),
            "leaked phys expr: {err}"
        );
        assert!(!err.details().to_string().contains("secret_flag_col"));
        assert!(err.details().to_string().contains("is_test"));
    }
}

#[test]
fn us2_operator_and_value_type_matrix_rejections() {
    for op in ["EQ", "between", "is_not_null", "NOT IN"] {
        assert_err(
            json!({"metrics":["total_order_count"],"filters":[{"field":"status","op":op,"value":"paid"}]}),
            "E_INVALID_QUERY",
            Some("filters[0].op"),
        );
    }
    for bad_value in [
        json!("10"),
        json!([10]),
        json!({"a":1}),
        json!(true),
        json!(null),
    ] {
        assert_err(
            json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"eq","value":bad_value}]}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
        );
    }
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"eq"}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    for bad_str in [json!(10), json!(false)] {
        assert_err(
            json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"eq","value":bad_str}]}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
        );
    }
    // 布尔类型字段测试使用 exposed=true 的字段（避免阶段 3 权限检查先行拦截）。
    let mut bool_model = base_model();
    for f in &mut bool_model.datasets[0].fields {
        if f.name == "is_test" {
            f.exposed = true;
        }
    }
    for bad_bool in [json!("true"), json!(0)] {
        let req = json!({"metrics":["order_amount"],"filters":[{"field":"is_test","op":"eq","value":bad_bool}]});
        let err = compile_metric_query(&bool_model, &req).unwrap_err();
        assert_eq!(err.code_str(), "E_INVALID_QUERY");
        assert_eq!(err.path(), Some("filters[0].value"));
    }
    assert!(compile_metric_query(
        &bool_model,
        &json!({"metrics":["order_amount"],"filters":[{"field":"is_test","op":"eq","value":false}]})
    ).is_ok());
}

#[test]
fn us2_in_list_rules_and_boundaries() {
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[]}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":"paid"}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    let too_many: Vec<Value> = (0..1001).map(|i| json!(format!("v{i}"))).collect();
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":too_many}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    for bad_arr in [
        json!(["paid", null]),
        json!(["paid", 1]),
        json!([1, "paid"]),
    ] {
        assert_err(
            json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":bad_arr}]}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
        );
    }
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"in","value":["10", 20]}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );

    let model = base_model();
    // 正例：in 长度 1 与 1000、数值整数与小数混算、is_null 两种合法形态、布尔 eq。
    let ok_1000: Vec<Value> = (0..1000).map(|i| json!(format!("P{i}"))).collect();
    let ok_cases = [
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":["paid"]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"in","value":ok_1000}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"in","value":[10, 20.5]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"is_null"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"is_null","value":null}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"product_id","op":"is_null","value":null}]}),
    ];
    for req in ok_cases {
        assert!(
            compile_metric_query(&model, &req).is_ok(),
            "should accept {req}"
        );
    }
}

#[test]
fn us2_is_null_value_and_timestamp_filter_rules() {
    for bad in [json!("x"), json!(0), json!(false)] {
        assert_err(
            json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"is_null","value":bad}]}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
        );
    }
    // timestamp 字段的所有 filters（含 is_null）按 Q3 澄清返回统一错误码与 path/reason。
    for ts_filter in [
        json!({"field":"created_at","op":"eq","value":"2026-12-01 10:00:00"}),
        json!({"field":"created_at","op":"in","value":["2026-12-01"]}),
        json!({"field":"created_at","op":"is_null"}),
        json!({"field":"created_at","op":"is_null","value":null}),
    ] {
        let model = base_model();
        let req = json!({"metrics":["total_order_count"],"filters":[ts_filter]});
        let err = compile_metric_query(&model, &req).expect_err("timestamp filter rejected");
        assert_eq!(err.code_str(), "E_INVALID_QUERY");
        assert_eq!(err.path(), Some("filters[0]"));
        assert_eq!(
            err.details()["reason"],
            json!("timestamp_filter_unsupported")
        );
    }
}

#[test]
fn us2_is_test_exposed_false_in_request_rejected_and_internal_allowed() {
    // base_model 中 is_test 已是 exposed:false；请求侧引用拒绝，而模型内部 fixed_filters 继续生效。
    assert_err(
        json!({"metrics":["total_order_count"],"filters":[{"field":"is_test","op":"eq","value":true}]}),
        "FIELD_NOT_EXPOSED",
        Some("filters[0].field"),
    );
    assert_err(
        json!({"metrics":["total_order_count"],"dimensions":["is_test"]}),
        "FIELD_NOT_EXPOSED",
        Some("dimensions[0]"),
    );
}

#[test]
fn us2_error_priority_and_determinism() {
    // 未知键 > 未知指标
    assert_err(
        json!({"group_by":1,"metrics":["not_exist"]}),
        "E_INVALID_QUERY",
        Some("group_by"),
    );
    // 未知指标（阶段3）> sort.order 非法值（阶段4）
    assert_err(
        json!({"metrics":["not_exist"],"sort":[{"by":"cash_received","order":"sideways"}]}),
        "E_NAME_NOT_FOUND",
        Some("metrics[0]"),
    );
    // filters[0] 未声明名称（阶段3）> filters[1] 值类型非法（阶段4）
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"ghost_field","op":"eq","value":1},{"field":"order_amount","op":"eq","value":"bad"}]}),
        "E_NAME_NOT_FOUND",
        Some("filters[0].field"),
    );

    let model = base_model();
    let complex_bad = json!({
        "metrics": ["order_amount", "not_exist"],
        "filters": [{"field": "status", "op": "eq", "value": 123}],
        "sort": [{"by": "bad", "order": "invalid"}]
    });
    let first = compile_metric_query(&model, &complex_bad).unwrap_err();
    for _ in 0..10 {
        let err = compile_metric_query(&model, &complex_bad).unwrap_err();
        assert_eq!(err.code_str(), first.code_str());
        assert_eq!(err.path(), first.path());
        assert_eq!(err.to_string(), first.to_string());
    }
}

#[test]
fn us2_invalid_requests_never_execute_sql_against_missing_table() {
    let mut model = base_model();
    model.datasets[0].source = "missing_table_for_precheck_xyz".to_string();
    model.trust.max_limit = 100;
    let conn = setup_orders_conn();

    let invalid_requests = [
        json!(null),
        json!({"metrics":["order_amount"],"time_range":null}),
        json!({"metrics":["order_amount"],"time_field":null}),
        json!({"metrics":["order_amount"],"group_by":["product_id"]}),
        json!({"metrics":[]}),
        json!({"metrics":["not_exist_metric"]}),
        json!({"metrics":["total_order_count"],"dimensions":["ghost"]}),
        json!({"metrics":["total_order_count"],"filters":[{"field":"ghost","op":"eq","value":1}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"eq","value":"10"}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"in","value":[]}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"status","op":"is_null","value":1}]}),
        json!({"metrics":["order_amount"],"filters":[{"field":"created_at","op":"is_null"}]}),
        json!({"metrics":["order_amount"],"sort":[{"by":"order_amount","extra":1}]}),
        json!({"metrics":["order_amount"],"limit":0}),
        json!({"metrics":["order_amount"],"limit":"10"}),
        json!({"metrics":["order_amount"],"limit":10.5}),
    ];
    for req in invalid_requests {
        let compile_err = compile_metric_query(&model, &req).expect_err("compile rejects");
        assert_ne!(compile_err.code_str(), "QUERY_EXECUTION_FAILED", "{req}");
        let exec_err =
            execute_metric_query(&conn, &model, &req).expect_err("exec rejects preflight");
        assert_eq!(exec_err.code_str(), compile_err.code_str(), "{req}");
        assert_eq!(exec_err.path(), compile_err.path(), "{req}");
    }
}

#[test]
fn us3_sort_by_whitelist_and_exposed_priority() {
    assert_err(
        json!({"metrics":["order_amount"],"sort":[{"by":"paid_amount"}]}),
        "E_INVALID_QUERY",
        Some("sort[0].by"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"sort":[{"by":"product_id"}]}),
        "E_INVALID_QUERY",
        Some("sort[0].by"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"sort":[{"by":"order_amount desc"}]}),
        "E_INVALID_QUERY",
        Some("sort[0].by"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"sort":[{"by":"is_test"}]}),
        "FIELD_NOT_EXPOSED",
        Some("sort[0].by"),
    );

    assert_err(
        json!({"metrics":["order_amount"],"dimensions":["product_id"],"sort":[{"by":"product_id"},{"by":"product_id"}]}),
        "E_INVALID_QUERY",
        Some("sort[1].by"),
    );
    for bad_order in [
        json!("DESC"),
        json!("desc nulls first"),
        json!(""),
        json!(null),
    ] {
        assert_err(
            json!({"metrics":["order_amount"],"sort":[{"by":"order_amount","order":bad_order}]}),
            "E_INVALID_QUERY",
            Some("sort[0].order"),
        );
    }

    let model = base_model();
    assert!(
        compile_metric_query(
            &model,
            &json!({"metrics":["order_amount"],"sort":[{"by":"order_amount"}]})
        )
        .is_ok()
    );
    assert!(
        compile_metric_query(
            &model,
            &json!({"metrics":["order_amount"],"sort":[{"by":"order_amount","order":"desc"}]})
        )
        .is_ok()
    );
}

#[test]
fn us3_limit_boundaries() {
    for bad_limit in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(10.0),
        json!("50"),
        json!(true),
        json!(null),
        json!(201),
    ] {
        assert_err(
            json!({"metrics":["order_amount"],"limit":bad_limit}),
            "E_INVALID_QUERY",
            Some("limit"),
        );
    }
    let model = base_model();
    for ok_limit in [1, 50, 200] {
        assert!(
            compile_metric_query(
                &model,
                &json!({"metrics":["order_amount"],"limit":ok_limit})
            )
            .is_ok()
        );
    }
    let mut big_model = base_model();
    big_model.trust.max_limit = 100_000;
    assert!(
        compile_metric_query(
            &big_model,
            &json!({"metrics":["order_amount"],"limit":100_000})
        )
        .is_ok()
    );
    let mut small_model = base_model();
    small_model.trust.max_limit = 100;
    assert_err_model(
        &small_model,
        &json!({"metrics":["order_amount"],"limit":101}),
        "E_INVALID_QUERY",
        Some("limit"),
    );
}

fn assert_err_model(
    model: &agentic_query::semantic::ModelFile,
    req: &Value,
    expected_code: &str,
    expected_path: Option<&str>,
) {
    let err = compile_metric_query(model, req).expect_err("must fail validation");
    assert_eq!(err.code_str(), expected_code, "{req}");
    assert_eq!(err.path(), expected_path, "{req}");
}

#[test]
fn us3_output_column_name_collision() {
    let model = base_model();
    assert!(compile_metric_query(&model, &json!({"metrics":["order_amount"]})).is_ok());
    assert!(
        compile_metric_query(
            &model,
            &json!({"dimensions":["order_amount"],"metrics":["total_order_count"]})
        )
        .is_ok()
    );

    let err1 = compile_metric_query(
        &model,
        &json!({"dimensions":["order_amount"],"metrics":["order_amount"]}),
    )
    .unwrap_err();
    assert_eq!(err1.code_str(), "E_INVALID_QUERY");
    assert_eq!(err1.path(), Some("metrics[0]"));
    assert_eq!(err1.details()["conflict_column"], json!("order_amount"));

    let err2 = compile_metric_query(
        &model,
        &json!({"dimensions":["order_amount"],"metrics":["cash_received","order_amount"]}),
    )
    .unwrap_err();
    assert_eq!(err2.code_str(), "E_INVALID_QUERY");
    assert_eq!(err2.path(), Some("metrics[1]"));
}

#[test]
fn us3_priority_value_errors_order() {
    assert_err(
        json!({"metrics":["order_amount"],"filters":[{"field":"order_amount","op":"eq","value":"bad"}],"sort":[{"by":"order_amount","order":"DESC"}]}),
        "E_INVALID_QUERY",
        Some("filters[0].value"),
    );
    assert_err(
        json!({"metrics":["order_amount"],"limit":0,"sort":[{"by":"unrequested","order":"asc"}]}),
        "E_INVALID_QUERY",
        Some("sort[0].by"),
    );
}
