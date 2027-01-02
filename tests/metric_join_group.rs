mod metric_join_support;

use agentic_query::semantic::metric_query::{
    MetricQueryResult, compile_metric_query, execute_metric_query,
};
use agentic_query::semantic::{
    Cardinality, DataType, DatasetDef, FieldDef, MetricDef, ModelFile, RelationshipDef, parse_model,
};
use metric_join_support::{join_model, paid_window, setup_join_conn, value_is_num};
use serde_json::{Value, json};

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn run_ok(model: &ModelFile, conn: &duckdb::Connection, req: &Value) -> MetricQueryResult {
    execute_metric_query(conn, model, req).unwrap_or_else(|e| {
        panic!(
            "expected query {req} to succeed, got {e} details={}",
            e.details()
        )
    })
}

fn group_metric<'a>(r: &'a MetricQueryResult, key: &str, col: usize) -> Option<&'a Value> {
    r.rows
        .iter()
        .find(|row| row[0] == Value::String(key.to_string()))
        .map(|row| &row[col])
}

fn result_schema_validator() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/metric-query-result.schema.json"
    ))
    .unwrap();
    jsonschema::validator_for(&schema).unwrap()
}

#[test]
fn us1_category_group_paid_amount_300_not_600() {
    let model = join_model();
    let conn = setup_join_conn();
    let req = json!({
        "metrics": ["paid_amount"],
        "dimensions": ["products.category"],
        "time_range": paid_window(),
        "time_field": "paid_at"
    });
    let r = run_ok(&model, &conn, &req);
    assert_eq!(r.rows.len(), 2, "rows={:?}", r.rows);
    assert_eq!(r.columns, vec!["products.category", "paid_amount"]);
    assert_eq!(r.applied.dimensions, vec!["products.category"]);
    assert_eq!(r.row_count, 2);
    assert!(
        value_is_num(group_metric(&r, "数码", 1).unwrap(), 300.0),
        "must be 300 not 600"
    );
    assert!(value_is_num(group_metric(&r, "家居", 1).unwrap(), 80.0));

    let j = serde_json::to_value(&r).unwrap();
    assert!(result_schema_validator().is_valid(&j));
}

#[test]
fn us1_multi_dim_attributes_single_join_and_raw_column_names() {
    let model = join_model();
    let conn = setup_join_conn();
    let req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["products.category", "products.name"],
        "time_range": paid_window(),
        "time_field": "paid_at"
    });
    let r = run_ok(&model, &conn, &req);
    assert_eq!(
        r.columns,
        vec!["products.category", "products.name", "cash_received"]
    );
    assert_eq!(
        r.applied.dimensions,
        vec!["products.category", "products.name"]
    );
    assert_eq!(r.rows.len(), 2, "rows={:?}", r.rows);

    let pair_val = |c0: &str, c1: &str| -> &Value {
        let row = r
            .rows
            .iter()
            .find(|row| row[0] == json!(c0) && row[1] == json!(c1))
            .expect("group row present");
        &row[2]
    };
    assert!(value_is_num(pair_val("数码", "机械键盘"), 300.0));
    assert_eq!(pair_val("家居", "保温杯"), &Value::Null);

    let compiled = compile_metric_query(&model, &req).unwrap();
    let sql_upper = normalize(&compiled.sql).to_uppercase();
    assert_eq!(
        sql_upper.matches("LEFT JOIN").count(),
        1,
        "dim must join once: {sql_upper}"
    );
}

fn composite_pk_model() -> ModelFile {
    parse_model(
        r#"
name: line_model
datasets:
  - name: line_orders
    source: line_orders
    primary_key: [order_id, line_no]
    fields:
      - {name: order_id, expression: "order_id", datatype: string}
      - {name: line_no, expression: "line_no", datatype: number}
      - {name: product_id, expression: "product_id", datatype: string}
      - {name: line_code, expression: "line_code", datatype: string}
      - {name: amount, expression: "amount", datatype: number}
    metrics:
      - {name: sum_amt, label: 金额, expression: SUM(amount)}
      - {name: cnt, label: 计数, expression: COUNT(*)}
  - name: products
    source: products
    primary_key: [product_id]
    fields:
      - {name: product_id, expression: "product_id", datatype: string}
      - {name: name, expression: "name", datatype: string}
relationships:
  - {name: lo_to_products, from: line_orders, to: products, from_columns: [product_id], to_columns: [product_id], cardinality: many_to_one}
trust:
  timezone: Asia/Shanghai
"#,
    )
    .unwrap()
}

#[test]
fn us1_composite_primary_key_dedup_repeats_count_once() {
    let model = composite_pk_model();
    let conn = setup_join_conn();
    conn.execute_batch(
        r#"
        CREATE TABLE line_orders (order_id VARCHAR, line_no DOUBLE, product_id VARCHAR, line_code VARCHAR, amount DOUBLE);
        INSERT INTO line_orders VALUES
            ('O1', 1, 'P1', 'A', 10),
            ('O1', 2, 'P1', 'B', 20),
            ('O1', 1, 'P1', 'A', 10);
        INSERT INTO products VALUES ('P1', '机械键盘', '数码');
        "#,
    )
    .unwrap();
    // products now has 3 identical P1 rows.

    let req = json!({
        "metrics": ["sum_amt", "cnt"],
        "dimensions": ["products.name"]
    });
    let r = run_ok(&model, &conn, &req);
    assert_eq!(r.rows.len(), 1, "rows={:?}", r.rows);
    assert!(
        value_is_num(&r.rows[0][1], 30.0),
        "sum_amt should be 10+20=30, got {:?}",
        r.rows[0]
    );
    assert!(
        value_is_num(&r.rows[0][2], 2.0),
        "cnt should be 2, got {:?}",
        r.rows[0]
    );
}

#[test]
fn us1_composite_join_key_requires_all_columns_equal() {
    let mut model = composite_pk_model();
    // Replace relationship with two-column key mapping to a dimension table brands(p_id, p_code, tag).
    model.datasets.truncate(1);
    model.relationships.clear();
    model.datasets.push(DatasetDef {
        name: "brands".to_string(),
        source: "brands".to_string(),
        primary_key: vec!["p_id".to_string(), "p_code".to_string()],
        fields: vec![
            FieldDef {
                name: "p_id".to_string(),
                expression: "p_id".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
            FieldDef {
                name: "p_code".to_string(),
                expression: "p_code".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
            FieldDef {
                name: "tag".to_string(),
                expression: "tag".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
        ],
        time_field: None,
        metrics: Vec::new(),
    });
    model.relationships.push(RelationshipDef {
        name: "lo_to_brands".to_string(),
        from: "line_orders".to_string(),
        to: "brands".to_string(),
        from_columns: vec!["product_id".to_string(), "line_code".to_string()],
        to_columns: vec!["p_id".to_string(), "p_code".to_string()],
        cardinality: Cardinality::ManyToOne,
    });

    let conn = setup_join_conn();
    conn.execute_batch(
        r#"
        CREATE TABLE line_orders (order_id VARCHAR, line_no DOUBLE, product_id VARCHAR, line_code VARCHAR, amount DOUBLE);
        INSERT INTO line_orders VALUES
            ('L1', 1, 'P1', 'A', 10),
            ('L2', 2, 'P1', 'C', 50);
        CREATE TABLE brands (p_id VARCHAR, p_code VARCHAR, tag VARCHAR);
        INSERT INTO brands VALUES ('P1', 'A', '甲牌'), ('P1', 'A', '甲牌'), ('P1', 'B', '乙牌');
        "#,
    )
    .unwrap();
    // L2 的 line_code='C' 在 brands 中没有 (P1, C) 记录 -> LEFT JOIN 未匹配进 NULL tag 组。

    let req = json!({"metrics": ["sum_amt"], "dimensions": ["brands.tag"]});
    let r = run_ok(&model, &conn, &req);
    assert_eq!(r.rows.len(), 2, "rows={:?}", r.rows);
    assert!(value_is_num(group_metric(&r, "甲牌", 1).unwrap(), 10.0));
    let null_row = r
        .rows
        .iter()
        .find(|row| row[0] == Value::Null)
        .expect("null brand group");
    assert!(value_is_num(&null_row[1], 50.0));
}

#[test]
fn us1_same_fact_pk_in_different_group_keys_counted_per_group() {
    let model = join_model();
    let conn = setup_join_conn();
    conn.execute_batch(
        "DELETE FROM products WHERE product_id = 'P1'; INSERT INTO products VALUES ('P1', '机械键盘', '数码'), ('P1', '机械键盘', '数码'), ('P1', '键帽', '配件');",
    )
    .unwrap();

    let req = json!({
        "metrics": ["cash_received"],
        "dimensions": ["products.category"],
        "filters": [{"field": "order_id", "op": "eq", "value": "O1"}],
        "time_range": paid_window(),
        "time_field": "paid_at"
    });
    let r = run_ok(&model, &conn, &req);
    assert_eq!(r.rows.len(), 2, "rows={:?}", r.rows);
    assert!(
        value_is_num(group_metric(&r, "数码", 1).unwrap(), 100.0),
        "identical 数码 rows must not double amount"
    );
    assert!(value_is_num(group_metric(&r, "配件", 1).unwrap(), 100.0));
}

#[test]
fn us1_no_dim_fields_uses_direct_sql_without_dedup_layer() {
    let model = join_model();
    let mut no_rel_model = model.clone();
    no_rel_model.relationships.clear();
    let conn = setup_join_conn();

    let requests = vec![
        json!({"metrics":["cash_received"],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["cash_received"],"dimensions":["product_id"],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["order_amount","cash_received"],"time_field":"paid_at","time_range":paid_window()}),
        json!({"metrics":["total_order_count"],"filters":[{"field":"status","op":"eq","value":"paid"}]}),
        json!({"metrics":["total_order_count"],"dimensions":["status"]}),
        json!({"metrics":["paid_amount"],"filters":[{"field":"order_amount","op":"gt","value":80}]}),
        json!({"metrics":["order_amount"],"dimensions":["product_id"],"sort":[{"by":"order_amount","order":"desc"}],"limit":2}),
        json!({"metrics":["total_order_count"],"time_range":{"start":"2026-12-02","end":"2026-12-02"},"time_field":"created_at"}),
        json!({"metrics":["paid_order_count"]}),
        json!({"metrics":["cash_received"],"dimensions":["order_id"],"limit":3}),
    ];
    assert!(requests.len() >= 10);

    for req in &requests {
        let c_with_rel = compile_metric_query(&model, req).expect("compiles with rel");
        let c_no_rel = compile_metric_query(&no_rel_model, req).expect("compiles without rel");
        assert_eq!(
            c_with_rel, c_no_rel,
            "non-dim query SQL/params must not change with relationships: {req}"
        );
        let upper = normalize(&c_with_rel.sql).to_uppercase();
        assert!(
            !upper.contains("JOIN"),
            "no JOIN expected: {}",
            c_with_rel.sql
        );
        assert!(
            !upper.contains("DEDUP"),
            "no dedup layer expected: {}",
            c_with_rel.sql
        );
        let r1 = run_ok(&model, &conn, req);
        let r2 = run_ok(&no_rel_model, &conn, req);
        assert_eq!(r1.rows, r2.rows);
    }

    let r_first = run_ok(&model, &conn, &requests[0]);
    assert!(value_is_num(&r_first.rows[0][0], 300.0));
}

#[test]
fn us1_one_to_one_forward_relation_supported_and_deduped() {
    let mut model = join_model();
    model.datasets.push(DatasetDef {
        name: "order_ext".to_string(),
        source: "order_ext".to_string(),
        primary_key: vec!["order_id".to_string()],
        fields: vec![
            FieldDef {
                name: "order_id".to_string(),
                expression: "order_id".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
            FieldDef {
                name: "channel".to_string(),
                expression: "channel".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
        ],
        time_field: None,
        metrics: Vec::<MetricDef>::new(),
    });
    model.relationships.push(RelationshipDef {
        name: "orders_to_ext".to_string(),
        from: "orders".to_string(),
        to: "order_ext".to_string(),
        from_columns: vec!["order_id".to_string()],
        to_columns: vec!["order_id".to_string()],
        cardinality: Cardinality::OneToOne,
    });

    let conn = setup_join_conn();
    conn.execute_batch(
        "CREATE TABLE order_ext (order_id VARCHAR, channel VARCHAR); INSERT INTO order_ext VALUES ('O1', '线上'), ('O1', '线上'), ('O2', '线下');",
    )
    .unwrap();

    let req = json!({
        "metrics": ["order_amount"],
        "dimensions": ["order_ext.channel"],
        "time_range": paid_window(),
        "time_field": "paid_at"
    });
    let r = run_ok(&model, &conn, &req);
    assert!(value_is_num(group_metric(&r, "线上", 1).unwrap(), 100.0));
    assert!(value_is_num(group_metric(&r, "线下", 1).unwrap(), 200.0));
}

#[test]
fn us1_dirty_dimension_matrix_12_plus_cases() {
    use std::collections::{BTreeMap, BTreeSet};

    for case_idx in 0..12 {
        let model = join_model();
        let conn = setup_join_conn();
        conn.execute_batch("DELETE FROM products;").unwrap();

        // 生成 12 组不同的脏维表组合（P1 重复 1..=5 次，交替叠加异属性、额外重复键与其他键重复）。
        let p1_dup = (case_idx % 5) + 1;
        let mut dim_rows: Vec<(&str, &str, &str)> = Vec::new();
        for _ in 0..p1_dup {
            dim_rows.push(("P1", "机械键盘", "数码"));
        }
        if case_idx % 3 == 1 {
            dim_rows.push(("P1", "键帽", "配件"));
        }
        if case_idx % 2 == 1 {
            dim_rows.push(("P1", "机械键盘", "数码"));
        }
        if case_idx % 4 == 2 {
            dim_rows.push(("P3", "保温杯", "家居"));
            dim_rows.push(("P3", "保温杯", "家居"));
        }
        let vals = dim_rows
            .iter()
            .map(|(p, n, c)| format!("('{p}', '{n}', '{c}')"))
            .collect::<Vec<_>>()
            .join(", ");
        conn.execute_batch(&format!("INSERT INTO products VALUES {vals};"))
            .unwrap();

        let mut facts: Vec<(&str, &str, f64, &str)> = vec![
            ("O1", "P1", 100.0, "paid"),
            ("O2", "P1", 200.0, "paid"),
            ("O4", "P3", 80.0, "settled"),
        ];
        if case_idx % 3 == 2 {
            conn.execute_batch("INSERT INTO orders VALUES ('OX', 'PX', 50, 50, 'paid', false, TIMESTAMP '2026-12-01 14:00:00', TIMESTAMP '2026-12-01 15:00:00');").unwrap();
            facts.push(("OX", "PX", 50.0, "paid"));
        }

        // 纯 Rust 数学定义 oracle：映射 分组类目 -> 不同事实主键集合（不用生产 SQL 计算期望值）。
        let mut groups: BTreeMap<Option<String>, BTreeSet<&str>> = BTreeMap::new();
        for (oid, pid, _pay, _st) in &facts {
            let cats: BTreeSet<&str> = dim_rows
                .iter()
                .filter(|(dp, _, _)| dp == pid)
                .map(|(_, _, cat)| *cat)
                .collect();
            if cats.is_empty() {
                groups.entry(None).or_default().insert(oid);
            } else {
                for cat in cats {
                    groups.entry(Some(cat.to_string())).or_default().insert(oid);
                }
            }
        }
        let pk_info: std::collections::BTreeMap<&str, (f64, &str)> = facts
            .iter()
            .map(|(o, _, pay, st)| (*o, (*pay, *st)))
            .collect();

        let req = json!({
            "metrics": ["paid_amount", "cash_received", "total_order_count"],
            "dimensions": ["products.category"],
            "time_range": paid_window(),
            "time_field": "paid_at"
        });
        let r = run_ok(&model, &conn, &req);
        assert_eq!(
            r.rows.len(),
            groups.len(),
            "case {case_idx} group count mismatch"
        );
        for row in &r.rows {
            let gkey = row[0].as_str().map(str::to_string);
            let pks = &groups[&gkey];
            let mut exp_paid = 0.0;
            let mut exp_cash = 0.0;
            let mut paid_rows = 0usize;
            let mut cash_rows = 0usize;
            for pk in pks {
                let (pay, st) = pk_info[pk];
                if st == "paid" || st == "settled" {
                    exp_paid += pay;
                    paid_rows += 1;
                }
                if st == "paid" {
                    exp_cash += pay;
                    cash_rows += 1;
                }
            }
            if paid_rows == 0 {
                assert_eq!(row[1], Value::Null, "empty SUM filter must be NULL");
            } else {
                assert!(value_is_num(&row[1], exp_paid));
            }
            if cash_rows == 0 {
                assert_eq!(row[2], Value::Null, "empty SUM filter must be NULL");
            } else {
                assert!(value_is_num(&row[2], exp_cash));
            }
            assert!(
                value_is_num(&row[3], pks.len() as f64),
                "case {case_idx} group {gkey:?} count"
            );
        }
    }
}
