use agentic_query::semantic::{FilterOpKind, FilterParam, ModelFile, parse_model, validate_model};
use serde_json::{Value, json};

fn base_yaml() -> String {
    r#"
name: sales
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    time_field: paid_at
    fields:
      - { name: order_id, expression: order_id, datatype: string }
      - { name: user_id, expression: user_id, datatype: string }
      - { name: pay_amount, expression: pay_amount, datatype: number }
      - { name: cost_dec, expression: cost_dec, datatype: decimal }
      - { name: status, expression: status, datatype: string }
      - { name: is_test, expression: is_test, datatype: boolean, exposed: false }
      - { name: is_active, expression: is_active, datatype: boolean }
      - { name: paid_at, expression: paid_at, datatype: timestamp }
      - { name: product_name, expression: product_name, datatype: string }
    metrics:
      - { name: cash_received, label: 实收金额, expression: "SUM(pay_amount) FILTER (WHERE status = 'paid')" }
  - name: refunds
    source: refunds
    primary_key: [refund_id]
    fields:
      - { name: refund_id, expression: refund_id, datatype: string }
      - { name: refund_amount, expression: refund_amount, datatype: number }
    metrics:
      - { name: refund_sum, label: 退款额, expression: "SUM(refund_amount)" }
"#
    .to_string()
}

fn base_model() -> ModelFile {
    parse_model(&base_yaml()).expect("base model must be valid")
}

fn expect_err_code(model: &ModelFile, code: &str) {
    let err = validate_model(model).expect_err("expected model validation error");
    assert_eq!(
        err.code().as_str(),
        code,
        "got msg={} path={:?}",
        err.message(),
        err.path()
    );
    assert!(err.path().is_some(), "expected non-empty path");
}

fn with_metrics_expr(expr: &str) -> ModelFile {
    let mut m = base_model();
    m.datasets[0].metrics[0].expression = expr.to_string();
    m
}

#[test]
fn story3_cross_reference_negatives() {
    // 1. primary_key empty / missing / duplicate
    let mut m = base_model();
    m.datasets[0].primary_key = vec![];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let mut m = base_model();
    m.datasets[0].primary_key = vec!["nope".into()];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let mut m = base_model();
    m.datasets[0].primary_key = vec!["order_id".into(), "order_id".into()];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    // 2. time_field missing or non timestamp
    let mut m = base_model();
    m.datasets[0].time_field = Some("status".into());
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let mut m = base_model();
    m.datasets[0].metrics[0].time_field = Some("ghost_ts".into());
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    // 3. metric references undeclared logical field (incl. FILTER)
    let m = with_metrics_expr("SUM(ghost_field)");
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let m = with_metrics_expr("SUM(pay_amount) FILTER (WHERE ghost_flag = true)");
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let m = with_metrics_expr("SUM(PayAmount)");
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    // 4. relationship errors
    for rel_mod in 0..6 {
        let mut m = base_model();
        m.relationships = vec![agentic_query::semantic::RelationshipDef {
            name: "r1".into(),
            from: "orders".into(),
            to: "refunds".into(),
            from_columns: vec!["order_id".into()],
            to_columns: vec!["refund_id".into()],
            cardinality: agentic_query::semantic::Cardinality::ManyToOne,
        }];
        match rel_mod {
            0 => m.relationships[0].from = "ghost".into(),
            1 => m.relationships[0].to_columns = vec!["refund_id".into(), "order_id".into()],
            2 => m.relationships[0].from_columns = vec![],
            3 => m.relationships[0].from_columns = vec!["not_a_col".into()],
            4 => m.relationships[0].name = "Bad-Rel-Name".into(),
            _ => {
                m.relationships.push(m.relationships[0].clone());
            }
        }
        expect_err_code(&m, "INVALID_MODEL_CONFIG");
    }

    // 5. policy invalid dataset / field / filter values
    for case in 0..5 {
        let mut m = base_model();
        let (ds, fp) = match case {
            0 => (
                "ghost_ds",
                FilterParam {
                    field: "order_id".into(),
                    op: FilterOpKind::Eq,
                    value: json!("1"),
                },
            ),
            1 => (
                "orders",
                FilterParam {
                    field: "not_col".into(),
                    op: FilterOpKind::Eq,
                    value: json!("1"),
                },
            ),
            2 => (
                "orders",
                FilterParam {
                    field: "status".into(),
                    op: FilterOpKind::In,
                    value: json!([]),
                },
            ),
            3 => (
                "orders",
                FilterParam {
                    field: "status".into(),
                    op: FilterOpKind::IsNull,
                    value: json!("x"),
                },
            ),
            _ => (
                "orders",
                FilterParam {
                    field: "status".into(),
                    op: FilterOpKind::In,
                    value: json!([1, "a"]),
                },
            ),
        };
        m.policy = Some(agentic_query::semantic::ModelPolicy {
            label: None,
            dataset_filters: [(ds.to_string(), vec![fp])].into_iter().collect(),
        });
        expect_err_code(&m, "INVALID_MODEL_CONFIG");
    }
    // policy referencing exposed:false field passes
    let mut m_ok = base_model();
    m_ok.policy = Some(agentic_query::semantic::ModelPolicy {
        label: None,
        dataset_filters: [(
            "orders".to_string(),
            vec![FilterParam {
                field: "is_test".into(),
                op: FilterOpKind::Eq,
                value: json!(false),
            }],
        )]
        .into_iter()
        .collect(),
    });
    validate_model(&m_ok).unwrap();

    // 6. keywords invalid / ambiguous cross-dataset duplicate metric
    let mut m = base_model();
    m.trust.keywords = vec![agentic_query::semantic::KeywordRule {
        words: vec![],
        allow_metrics: vec!["cash_received".into()],
    }];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    m.trust.keywords = vec![agentic_query::semantic::KeywordRule {
        words: vec![" ".into()],
        allow_metrics: vec!["cash_received".into()],
    }];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    m.trust.keywords = vec![agentic_query::semantic::KeywordRule {
        words: vec!["实收".into()],
        allow_metrics: vec!["nope_metric".into()],
    }];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    let mut dup = base_model();
    dup.datasets[1].metrics[0].name = "cash_received".to_string();
    dup.trust.keywords = vec![agentic_query::semantic::KeywordRule {
        words: vec!["实收".into()],
        allow_metrics: vec!["cash_received".into()],
    }];
    expect_err_code(&dup, "INVALID_MODEL_CONFIG");
    // without keyword reference, cross-dataset same metric name is allowed in stage 01
    let mut dup_ok = base_model();
    dup_ok.datasets[1].metrics[0].name = "cash_received".to_string();
    validate_model(&dup_ok).unwrap();
}

#[test]
fn story3_naming_boundaries_and_manual_model_validate() {
    for good_name in ["a".to_string(), format!("a{}", "b".repeat(62))] {
        let mut m = base_model();
        m.name = good_name;
        validate_model(&m).unwrap();
    }
    for bad_name in [
        &"a".repeat(64),
        "1abc",
        "_a",
        "order-amount",
        "a.b",
        "OrderID",
        "实收金额",
    ] {
        let mut m = base_model();
        m.name = bad_name.to_string();
        expect_err_code(&m, "INVALID_MODEL_CONFIG");
    }

    // Field/metric/dataset/relationship name checks on manually constructed ModelFile
    let mut m = base_model();
    m.datasets[0].fields[0].name = "BadName".to_string();
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let mut m = base_model();
    m.datasets[0].metrics[0].name = "实收".to_string();
    expect_err_code(&m, "INVALID_MODEL_CONFIG");
    let mut m = base_model();
    m.datasets[0].metrics[0].label = "  ".to_string();
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    // FilterParam matrix checks
    for op in [
        FilterOpKind::Eq,
        FilterOpKind::Ne,
        FilterOpKind::Gt,
        FilterOpKind::Gte,
        FilterOpKind::Lt,
        FilterOpKind::Lte,
    ] {
        let mut ok_m = base_model();
        ok_m.trust.fixed_filters = vec![FilterParam {
            field: "status".into(),
            op,
            value: json!("paid"),
        }];
        validate_model(&ok_m).unwrap();

        let mut missing = base_model();
        missing.trust.fixed_filters = vec![FilterParam {
            field: "status".into(),
            op,
            value: Value::Null,
        }];
        expect_err_code(&missing, "INVALID_MODEL_CONFIG");
    }
    let mut ok_in = base_model();
    ok_in.trust.fixed_filters = vec![FilterParam {
        field: "status".into(),
        op: FilterOpKind::In,
        value: Value::Array((0..1000).map(|i| json!(i)).collect()),
    }];
    validate_model(&ok_in).unwrap();

    let mut too_many = base_model();
    too_many.trust.fixed_filters = vec![FilterParam {
        field: "status".into(),
        op: FilterOpKind::In,
        value: Value::Array((0..1001).map(|i| json!(i)).collect()),
    }];
    expect_err_code(&too_many, "INVALID_MODEL_CONFIG");

    let mut null_in = base_model();
    null_in.trust.fixed_filters = vec![FilterParam {
        field: "status".into(),
        op: FilterOpKind::In,
        value: json!(["paid", null]),
    }];
    expect_err_code(&null_in, "INVALID_MODEL_CONFIG");
}

#[test]
fn filter_ownership_and_trust_bounds() {
    let mut m = base_model();
    m.trust.fixed_filters = vec![FilterParam {
        field: "refund_amount".into(),
        op: FilterOpKind::Eq,
        value: json!(1),
    }];
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    let mut m = base_model();
    m.trust.primary_time_field = Some("refund_amount".into());
    expect_err_code(&m, "INVALID_MODEL_CONFIG");

    let mut m = base_model();
    m.trust.primary_time_field = Some("paid_at".into());
    validate_model(&m).unwrap();

    for trust_mod in 0..6 {
        let mut m = base_model();
        match trust_mod {
            0 => m.trust.max_time_span_days = 0,
            1 => m.trust.max_time_span_days = 3651,
            2 => m.trust.default_limit = 0,
            3 => {
                m.trust.default_limit = 100;
                m.trust.max_limit = 50;
            }
            4 => m.trust.max_limit = 100_001,
            _ => m.trust.timezone = "Bad Zone".into(),
        }
        expect_err_code(&m, "INVALID_MODEL_CONFIG");
    }

    // relationship column pair cap 16
    let mut m16 = base_model();
    let cols16: Vec<String> = m16.datasets[0]
        .fields
        .iter()
        .take(16)
        .map(|f| f.name.clone())
        .collect();
    m16.relationships = vec![agentic_query::semantic::RelationshipDef {
        name: "r16".into(),
        from: "orders".into(),
        to: "refunds".into(),
        from_columns: cols16.clone(),
        to_columns: cols16,
        cardinality: agentic_query::semantic::Cardinality::OneToOne,
    }];
    m16.relationships[0].from_columns = (0..16).map(|_| "order_id".into()).collect();
    m16.relationships[0].to_columns = (0..16).map(|_| "refund_id".into()).collect();
    m16.relationships[0].cardinality = agentic_query::semantic::Cardinality::ManyToOne;
    validate_model(&m16).unwrap();

    let mut m17 = m16;
    m17.relationships[0].from_columns = (0..17).map(|_| "order_id".into()).collect();
    m17.relationships[0].to_columns = (0..17).map(|_| "refund_id".into()).collect();
    expect_err_code(&m17, "INVALID_MODEL_CONFIG");

    // first item pure dimension check
    let dim_only_first = r#"
name: dim_first_bad
datasets:
  - name: products
    source: products
    primary_key: [product_id]
    fields:
      - { name: product_id, expression: product_id, datatype: string }
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - { name: order_id, expression: order_id, datatype: string }
      - { name: product_id, expression: product_id, datatype: string }
    metrics:
      - { name: cnt, label: 单数, expression: "COUNT(*)" }
relationships:
  - { name: r1, from: orders, to: products, from_columns: [product_id], to_columns: [product_id], cardinality: many_to_one }
"#;
    assert!(parse_model(dim_only_first).is_err());
}

#[test]
fn fr025_static_type_positive_and_negative_cases() {
    for ok_expr in [
        "SUM(pay_amount)",
        "AVG(pay_amount)",
        "MIN(status)",
        "MAX(paid_at)",
        "COUNT(DISTINCT status)",
        "SUM(pay_amount) FILTER (WHERE is_active = true)",
        "SUM(pay_amount) FILTER (WHERE pay_amount >= 10 AND status IN ('paid'))",
        "SUM(COALESCE(pay_amount, cost_dec))",
        "SUM(NULLIF(pay_amount, 0))",
        "SUM(CASE WHEN pay_amount > 1 THEN 10 ELSE 20 END)",
        "SUM(pay_amount) FILTER (WHERE NOT (pay_amount = 0))",
    ] {
        validate_model(&with_metrics_expr(ok_expr))
            .unwrap_or_else(|e| panic!("positive `{ok_expr}` failed: {e}"));
    }

    // Field scalar numeric arithmetic typecheck
    let mut m_field = base_model();
    m_field.datasets[0].fields[2].expression = "pay_amt_cents / 100.0".to_string();
    validate_model(&m_field).unwrap();

    for bad_expr in [
        "SUM(status)",
        "AVG(is_test)",
        "SUM(paid_at)",
        "SUM(product_name)",
        "SUM(pay_amount) FILTER (WHERE 1)",
        "SUM(pay_amount) FILTER (WHERE pay_amount)",
        "SUM(CASE WHEN pay_amount > 1 THEN 'high' ELSE 0 END)",
        "NULLIF(pay_amount, 'x')",
        "SUM(pay_amount) FILTER (WHERE pay_amount = 'paid')",
        "SUM(status - 1)",
    ] {
        let m = with_metrics_expr(bad_expr);
        let err = validate_model(&m).unwrap_err();
        assert_eq!(
            err.code().as_str(),
            "INVALID_MODEL_CONFIG",
            "input `{bad_expr}` gave {err}"
        );
        assert_eq!(
            err.path(),
            Some("datasets[0].metrics[0].expression"),
            "bad path for `{bad_expr}`"
        );
        assert!(err.details().is_object());
    }
}

#[test]
fn model_expression_error_path_preserves_code_and_position() {
    let mut m = base_model();
    m.datasets[1].metrics[0].expression = "SUM(x); DROP TABLE t".to_string();
    let err = validate_model(&m).unwrap_err();
    assert_eq!(err.code().as_str(), "UNSUPPORTED_EXPRESSION");
    assert_eq!(err.path(), Some("datasets[1].metrics[0].expression"));
    assert!(err.details()["position"].is_u64());

    m.datasets[1].metrics[0].expression = "SUM((x)".to_string();
    let err2 = validate_model(&m).unwrap_err();
    assert_eq!(err2.code().as_str(), "EXPRESSION_SYNTAX_ERROR");
    assert_eq!(err2.path(), Some("datasets[1].metrics[0].expression"));
    assert!(err2.details()["position"].is_u64());
}

#[test]
fn yaml_unknown_field_and_chinese_key_end_to_end() {
    let y = format!("{}\nturst: {{}}\n", base_yaml().trim());
    let err = parse_model(&y).unwrap_err();
    assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");

    let y_cn = base_yaml().replace("name: cash_received", "name: \"实收金额\"");
    let err_cn = parse_model(&y_cn).unwrap_err();
    assert_eq!(err_cn.code().as_str(), "INVALID_MODEL_CONFIG");

    let mut m_ok = base_model();
    m_ok.datasets[0].metrics[0].label = "实收金额".to_string();
    validate_model(&m_ok).unwrap();
}
