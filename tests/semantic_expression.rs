use agentic_query::semantic::{BinaryOp, Expr, ExpressionKind, ModelSpecError, parse_expression};

fn parse_agg(input: &str) -> Expr {
    parse_expression(input, ExpressionKind::MetricAggregate)
        .unwrap_or_else(|e| panic!("expected OK for `{input}`, got {e}"))
        .root
}

fn assert_code(input: &str, kind: ExpressionKind, expected_code: &str) -> ModelSpecError {
    let err = parse_expression(input, kind).expect_err(&format!("expected `{input}` to fail"));
    assert_eq!(
        err.code().as_str(),
        expected_code,
        "input `{input}` produced message `{}` reason {:?}",
        err.message(),
        err.details()["reason"]
    );
    assert!(
        err.path().is_some(),
        "expression error path must be present: {input}"
    );
    err
}

fn find_texts<'a>(expr: &'a Expr, out: &mut Vec<&'a str>) {
    match expr {
        Expr::Text(s) => out.push(s.as_str()),
        Expr::UnaryNeg(c) | Expr::Not(c) | Expr::IsNull { expr: c, .. } => find_texts(c, out),
        Expr::Binary { left, right, .. }
        | Expr::Coalesce(left, right)
        | Expr::NullIf(left, right) => {
            find_texts(left, out);
            find_texts(right, out);
        }
        Expr::InList {
            expr: inner, items, ..
        } => {
            find_texts(inner, out);
            for i in items {
                find_texts(i, out);
            }
        }
        Expr::CaseWhen { arms, else_expr } => {
            for (c, v) in arms {
                find_texts(c, out);
                find_texts(v, out);
            }
            if let Some(e) = else_expr {
                find_texts(e, out);
            }
        }
        Expr::Agg { arg, filter, .. } => {
            if let Some(a) = arg {
                find_texts(a, out);
            }
            if let Some(f) = filter {
                find_texts(f, out);
            }
        }
        _ => {}
    }
}

#[test]
fn story1_scenario1_filter_in_summary() {
    let parsed = parse_expression(
        "SUM(pay_amount) FILTER (WHERE status IN ('paid', 'settled'))",
        ExpressionKind::MetricAggregate,
    )
    .unwrap();
    assert_eq!(parsed.summary.aggregate_count, 1);
    assert!(parsed.summary.has_aggregate);
    assert_eq!(
        parsed
            .summary
            .logical_fields
            .into_iter()
            .collect::<Vec<_>>(),
        vec!["pay_amount".to_string(), "status".to_string()]
    );
    assert!(parsed.summary.physical_columns.is_empty());
    match parsed.root {
        Expr::Agg {
            filter: Some(_), ..
        } => {}
        other => panic!("expected Agg with filter, got {other:?}"),
    }
}

#[test]
fn story1_scenario2_ratio_nullif() {
    let root = parse_agg("SUM(order_amount) / NULLIF(COUNT(order_id), 0)");
    match root {
        Expr::Binary {
            op: BinaryOp::Div,
            left,
            right,
        } => {
            assert!(matches!(*left, Expr::Agg { .. }));
            assert!(matches!(*right, Expr::NullIf(_, _)));
        }
        other => panic!("expected division, got {other:?}"),
    }
    let s = agentic_query::semantic::ExprSummary::from_expr(&parse_agg("SUM(a)+SUM(b)"));
    assert_eq!(s.aggregate_count, 2);
}

#[test]
fn story1_scenario3_escaped_quote_and_case() {
    let root = parse_agg("SUM(CASE WHEN status = 'it''s' THEN pay_amount ELSE 0 END)");
    let mut texts = Vec::new();
    find_texts(&root, &mut texts);
    assert_eq!(texts, vec!["it's"]);
}

#[test]
fn story1_scenario4_injection_and_comments_rejected() {
    assert_code(
        "SUM(x); DROP TABLE orders",
        ExpressionKind::MetricAggregate,
        "UNSUPPORTED_EXPRESSION",
    );
    assert_code(
        "pay_amount -- 注释",
        ExpressionKind::FieldScalar,
        "UNSUPPORTED_EXPRESSION",
    );
    assert_code(
        "x /* 注释 */",
        ExpressionKind::FieldScalar,
        "UNSUPPORTED_EXPRESSION",
    );
    assert_code(
        "SUM(x)*/",
        ExpressionKind::MetricAggregate,
        "UNSUPPORTED_EXPRESSION",
    );
}

#[test]
fn story1_scenario5_disallowed_constructs_rejected() {
    for bad in [
        "SUM(a) OVER (ORDER BY b)",
        "x IN (SELECT y FROM t)",
        "read_csv('x')",
        "BETWEEN 1 AND 3",
        "x BETWEEN 1 AND 3",
        "CAST(x AS INT)",
        "CASE x WHEN 1 THEN 2 END",
        "SUM(DISTINCT x)",
        "AVG(DISTINCT x)",
        "pay_amount FILTER (WHERE x = 1)",
        "SUM(*)",
        "AVG(*)",
        "catalog.schema.col",
        "orders.amount",
    ] {
        let kind = if bad.starts_with("pay_amount") {
            ExpressionKind::FieldScalar
        } else {
            ExpressionKind::MetricAggregate
        };
        assert_code(bad, kind, "UNSUPPORTED_EXPRESSION");
    }
}

#[test]
fn story1_scenario6_usage_mismatch() {
    assert_code(
        "SUM(price)",
        ExpressionKind::FieldScalar,
        "INVALID_MODEL_CONFIG",
    );
    assert_code(
        "pay_amount * 1.1",
        ExpressionKind::MetricAggregate,
        "INVALID_MODEL_CONFIG",
    );
    let ok = parse_expression("net_cents / 100.0", ExpressionKind::FieldScalar).unwrap();
    assert!(!ok.summary.has_aggregate);
    assert!(ok.summary.physical_columns.contains("net_cents"));
}

#[test]
fn expression_grammar_operator_precedence_and_atoms() {
    // Precedence: (1 + 2) * 3 vs 1 + 2 * 3（标量优先级用字段标量用途验证）
    let scalar_add = parse_expression("1 + 2 * 3", ExpressionKind::FieldScalar)
        .unwrap()
        .root;
    match scalar_add {
        Expr::Binary {
            op: BinaryOp::Add,
            left,
            right,
        } => {
            assert!(matches!(*left, Expr::Number { ref raw } if raw == "1"));
            assert!(matches!(
                *right,
                Expr::Binary {
                    op: BinaryOp::Mul,
                    ..
                }
            ));
        }
        other => panic!("unexpected AST {other:?}"),
    }
    let scalar_mul = parse_expression("(1 + 2) * 3", ExpressionKind::FieldScalar)
        .unwrap()
        .root;
    match scalar_mul {
        Expr::Binary {
            op: BinaryOp::Mul, ..
        } => {}
        other => panic!("expected mul root, got {other:?}"),
    }
    for ok in [
        "MIN(a) FILTER (WHERE b IS NOT NULL)",
        "MAX(a) FILTER (WHERE b IS NULL)",
        "AVG(a % 2) FILTER (WHERE b <> 3 AND NOT c = 4)",
        "COUNT(DISTINCT a) FILTER (WHERE b NOT IN (1, 2, 3))",
        "SUM(COALESCE(NULLIF(a, b), 0))",
        "SUM(CASE WHEN a >= 1 AND a <= 5 THEN b WHEN a > 5 THEN c ELSE 0 END)",
        "SUM(a) FILTER (WHERE note = '含 -- 与 SELECT; 文本')",
        "sum(lower_col)", // lower-case function name must fail if lowercase ident? sum is whitelist case-insensitive; arg lower_col is fine -> SUM column named lower_col valid in parse
        "sum(amount) FILTER (where status = 'paid')",
    ] {
        // `sum(lower_col)` is a valid aggregate over logical column `lower_col`
        let _ = parse_agg(ok);
    }
}

#[test]
fn syntax_errors_have_deterministic_code() {
    for bad in [
        "",
        "   ",
        "'abc",
        "(a + b",
        "a +",
        "a + b extra",
        "x IN ()",
        "x IN ('x', 1)",
        "x IN ('x', y)",
        "x IN (NULL)",
        "x NOT IN (1, NULL)",
        "a = b = c",
        "1 < x <= 2",
        "+5",
        ".5",
        "5.",
        "1e5",
        "NULLIF(a)",
        "COALESCE(a,b,c)",
        "COUNT(a, b)",
        "COUNT()",
        "COUNT(DISTINCT *)",
        "CASE WHEN a=1 END",
        "CASE WHEN a=1 THEN 1",
        "SUM(x) FILTER (WHERE SUM(y) > 0)",
    ] {
        assert_code(
            bad,
            ExpressionKind::MetricAggregate,
            "EXPRESSION_SYNTAX_ERROR",
        );
    }
    // Parenthesized comparison is legal boolean grammar (left-assoc not chained without parens)
    let _ = parse_agg("COUNT(*) FILTER (WHERE (a < b) = true)");
}

#[test]
fn resource_limits_fail_gracefully() {
    let long_expr = format!("SUM('{}')", "x".repeat(16_400));
    let err = assert_code(
        &long_expr,
        ExpressionKind::MetricAggregate,
        "EXPRESSION_SYNTAX_ERROR",
    );
    assert_eq!(err.details()["reason"], serde_json::json!("limit_exceeded"));

    let many_tokens = std::iter::repeat_n("a", 2050)
        .collect::<Vec<_>>()
        .join(" + ");
    let err = assert_code(
        &many_tokens,
        ExpressionKind::MetricAggregate,
        "EXPRESSION_SYNTAX_ERROR",
    );
    assert_eq!(err.details()["reason"], serde_json::json!("limit_exceeded"));

    let deep_parens = format!("{}SUM(a){}", "(".repeat(200), ")".repeat(200));
    let err = assert_code(
        &deep_parens,
        ExpressionKind::MetricAggregate,
        "EXPRESSION_SYNTAX_ERROR",
    );
    assert_eq!(err.details()["reason"], serde_json::json!("limit_exceeded"));

    let deep_not = format!("{}SUM(a)", "NOT ".repeat(80));
    let err = assert_code(
        &deep_not,
        ExpressionKind::MetricAggregate,
        "EXPRESSION_SYNTAX_ERROR",
    );
    assert_eq!(err.details()["reason"], serde_json::json!("limit_exceeded"));

    let chain = (1..=100)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    let long_sum = format!("SUM({chain})");
    let err = assert_code(
        &long_sum,
        ExpressionKind::MetricAggregate,
        "EXPRESSION_SYNTAX_ERROR",
    );
    assert_eq!(err.details()["reason"], serde_json::json!("limit_exceeded"));
}

#[test]
fn sc002_at_least_25_positive_expressions_pass() {
    let metric_positives = [
        "SUM(a)",
        "SUM(a + b)",
        "SUM(a - b) FILTER (WHERE c <= 10 OR d >= 2)",
        "AVG(x / NULLIF(y, 0))",
        "COUNT(*)",
        "COUNT(a)",
        "COUNT(1)",
        "COUNT(DISTINCT user_id)",
        "SUM(CASE WHEN a IS NULL THEN 0 ELSE a END)",
        "MIN(a) FILTER (WHERE b NOT IN ('x','y'))",
        "MAX(a) FILTER (WHERE b = 'z' OR c <> 'w')",
        "SUM(-amount)",
        "SUM(a) FILTER (WHERE NOT (x = 1))",
        "SUM(a) FILTER (WHERE a IS NOT NULL)",
        "SUM(a) FILTER (WHERE source.kind = 'paid' AND source.level <> 'test')",
        "COALESCE(SUM(a), 0)",
        "NULLIF(SUM(a), SUM(b))",
        "MIN(price) FILTER (WHERE status = 'ok')",
        "MAX(price) FILTER (WHERE status <> 'off')",
        "AVG(score) FILTER (WHERE score > 0)",
    ];
    let scalar_positives = [
        "amount",
        "source.raw_amount",
        "a + b * c - d / e % f",
        "(a + b) * (c - d)",
        "CASE WHEN a > 0 THEN a ELSE -a END",
    ];
    assert!(metric_positives.len() + scalar_positives.len() >= 25);
    for expr in metric_positives {
        let p = parse_expression(expr, ExpressionKind::MetricAggregate)
            .unwrap_or_else(|e| panic!("metric positive `{expr}` failed: {e}"));
        assert!(p.summary.has_aggregate && p.summary.aggregate_count >= 1);
    }
    for expr in scalar_positives {
        let p = parse_expression(expr, ExpressionKind::FieldScalar)
            .unwrap_or_else(|e| panic!("scalar positive `{expr}` failed: {e}"));
        assert!(!p.summary.has_aggregate);
    }
}

#[test]
fn summary_separates_logical_and_physical_columns() {
    let p = parse_expression(
        "SUM(pay_amount) FILTER (WHERE source.flag = true AND status = 'paid')",
        ExpressionKind::MetricAggregate,
    )
    .unwrap();
    assert_eq!(
        p.summary.logical_fields.into_iter().collect::<Vec<_>>(),
        vec!["pay_amount".to_string(), "status".to_string()]
    );
    assert_eq!(
        p.summary.physical_columns.into_iter().collect::<Vec<_>>(),
        vec!["flag".to_string()]
    );
}
