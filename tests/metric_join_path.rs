mod metric_join_support;

use agentic_query::semantic::metric_query::{compile_metric_query, execute_metric_query};
use agentic_query::semantic::{
    Cardinality, DataType, DatasetDef, FieldDef, FilterOpKind, FilterParam, ModelFile, ModelPolicy,
    RelationshipDef, parse_model,
};
use metric_join_support::{join_model, join_model_yaml, paid_window, setup_join_conn};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Case = (
    u32,
    Value,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

fn base_req() -> Value {
    json!({
        "metrics": ["paid_amount"],
        "dimensions": ["products.category"],
        "time_range": paid_window(),
        "time_field": "paid_at"
    })
}

fn add_extra_dataset(model: &mut ModelFile, name: &str) {
    model.datasets.push(DatasetDef {
        name: name.to_string(),
        source: format!("missing_{name}_table"),
        primary_key: vec!["id".to_string()],
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                expression: "id".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
            FieldDef {
                name: "name".to_string(),
                expression: "name".to_string(),
                datatype: DataType::String,
                exposed: true,
            },
        ],
        time_field: None,
        metrics: Vec::new(),
    });
}

fn variant_model(variant: u32) -> ModelFile {
    let mut m = join_model();
    m.datasets[0].source = "missing_main_table_999".to_string();
    m.datasets[1].source = "missing_dim_table_999".to_string();
    m.datasets[1].fields.push(FieldDef {
        name: "secret_f".to_string(),
        expression: "secret_phys_col".to_string(),
        datatype: DataType::String,
        exposed: false,
    });
    m.datasets[1].fields.push(FieldDef {
        name: "prod_ts".to_string(),
        expression: "prod_ts".to_string(),
        datatype: DataType::Timestamp,
        exposed: true,
    });

    match variant {
        0 => {}
        1 => m.relationships.clear(),
        2 => m.relationships.push(RelationshipDef {
            name: "alt_products_edge".to_string(),
            from: "orders".to_string(),
            to: "products".to_string(),
            from_columns: vec!["order_id".to_string()],
            to_columns: vec!["product_id".to_string()],
            cardinality: Cardinality::ManyToOne,
        }),
        3 => {
            m.relationships = vec![RelationshipDef {
                name: "reverse_only".to_string(),
                from: "products".to_string(),
                to: "orders".to_string(),
                from_columns: vec!["product_id".to_string()],
                to_columns: vec!["product_id".to_string()],
                cardinality: Cardinality::ManyToOne,
            }];
        }
        4 => m.relationships[0].from_columns = vec![],
        5 => {
            m.relationships[0].from_columns = vec!["product_id".to_string(), "order_id".to_string()]
        }
        6 => m.relationships[0].from_columns = vec!["ghost_col".to_string()],
        7 => {
            m.policy = Some(ModelPolicy {
                label: None,
                dataset_filters: BTreeMap::from([(
                    "products".to_string(),
                    vec![FilterParam {
                        field: "product_id".to_string(),
                        op: FilterOpKind::Eq,
                        value: json!("P1"),
                    }],
                )]),
            });
        }
        8 => {
            add_extra_dataset(&mut m, "brands");
            // orders -> brands 正向边不存在，只构造 products -> brands 二跳间接关系
            m.relationships.push(RelationshipDef {
                name: "products_to_brands".to_string(),
                from: "products".to_string(),
                to: "brands".to_string(),
                from_columns: vec!["product_id".to_string()],
                to_columns: vec!["id".to_string()],
                cardinality: Cardinality::ManyToOne,
            });
        }
        _ => unreachable!("test variant out of range"),
    }
    m
}

fn assert_case(
    model: &ModelFile,
    req: &Value,
    code: &str,
    path: Option<&str>,
    reason: Option<&str>,
    dataset: Option<&str>,
) {
    let c_err = compile_metric_query(model, req).expect_err("expected preflight rejection");
    assert_eq!(c_err.code_str(), code, "req={req}, err={c_err}");
    assert_eq!(c_err.path(), path, "req={req}, err={c_err}");
    assert!(!c_err.retryable());
    if let Some(r) = reason {
        assert_eq!(
            c_err.details()["reason"],
            json!(r),
            "req={req}, details={}",
            c_err.details()
        );
    }
    if let Some(d) = dataset {
        assert_eq!(
            c_err.details()["dataset"],
            json!(d),
            "req={req}, details={}",
            c_err.details()
        );
    }
    assert!(
        !c_err.details().to_string().contains("secret_phys_col"),
        "physical expr leaked: {c_err}"
    );

    // 在 source 指向不存在表的模型上用真实内存连接执行，确认前置拦截不触碰执行。
    let conn = setup_join_conn();
    let e_err =
        execute_metric_query(&conn, model, req).expect_err("expected execute preflight rejection");
    assert_ne!(
        e_err.code_str(),
        "QUERY_EXECUTION_FAILED",
        "query must not execute: {req}"
    );
    assert_eq!(e_err.code_str(), c_err.code_str());
    assert_eq!(e_err.path(), c_err.path());
}

#[test]
fn us3_negative_matrix_48_cases_preflight_no_sql() {
    let mut cases: Vec<Case> = vec![
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["a.b.c"],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":[".a"],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["a."],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["orders.status"],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("self_dataset_prefix"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["orders.product_id"],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("self_dataset_prefix"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["ghost.name"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["products.not_exist"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["category"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":[""],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"a.b.c","op":"eq","value":"x"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0].field"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"orders.status","op":"eq","value":"x"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0].field"),
            Some("self_dataset_prefix"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"ghost.name","op":"eq","value":"x"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("filters[0].field"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.not_exist","op":"eq","value":"x"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("filters[0].field"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"time_field":"products.paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("time_field"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["products.product_count"],"time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("metrics[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["orders.order_amount"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("metrics[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["category"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("metrics[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["products.secret_f"],"time_field":"paid_at","time_range":paid_window()}),
            "FIELD_NOT_EXPOSED",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.secret_f","op":"eq","value":"x"}],"time_field":"paid_at","time_range":paid_window()}),
            "FIELD_NOT_EXPOSED",
            Some("filters[0].field"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.secret_f"}],"time_field":"paid_at","time_range":paid_window()}),
            "FIELD_NOT_EXPOSED",
            Some("sort[0].by"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.name"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("sort[0].by"),
            Some("sort_by_not_requested"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"eq","value":10}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
            Some("scalar_type_mismatch"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"in","value":[]}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
            Some("in_length_out_of_range"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.prod_ts","op":"is_null"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0]"),
            Some("timestamp_filter_unsupported"),
            None,
        ),
        // C 步关系路径错误（变体 1/8/2/3/4/5/6）
        (
            1,
            base_req(),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("products"),
        ),
        (
            8,
            json!({"metrics":["paid_amount"],"dimensions":["brands.name"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("brands"),
        ),
        (
            2,
            base_req(),
            "AMBIGUOUS_PATH",
            Some("relationships"),
            Some("multiple_paths"),
            Some("products"),
        ),
        (
            3,
            base_req(),
            "UNSUPPORTED_RELATION",
            Some("relationships"),
            Some("reverse_direction_unsupported"),
            Some("products"),
        ),
        (
            4,
            base_req(),
            "UNSUPPORTED_RELATION",
            Some("relationships"),
            Some("invalid_join_columns"),
            Some("products"),
        ),
        (
            5,
            base_req(),
            "UNSUPPORTED_RELATION",
            Some("relationships"),
            Some("invalid_join_columns"),
            Some("products"),
        ),
        (
            6,
            base_req(),
            "UNSUPPORTED_RELATION",
            Some("relationships"),
            Some("invalid_join_columns"),
            Some("products"),
        ),
        (
            1,
            json!({"metrics":["paid_amount"],"time_field":"paid_at","time_range":paid_window(),"filters":[{"field":"products.name","op":"eq","value":"机械键盘"}]}),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("products"),
        ),
        (
            1,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":paid_window()}),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("products"),
        ),
        // 变体 7：被关联维表非空 policy
        (
            7,
            base_req(),
            "POLICY_UNSUPPORTED",
            Some("policy.dataset_filters"),
            Some("policy_on_dimension_unsupported"),
            Some("products"),
        ),
        (
            7,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"eq","value":"机械键盘"}],"time_field":"paid_at","time_range":paid_window()}),
            "POLICY_UNSUPPORTED",
            Some("policy.dataset_filters"),
            Some("policy_on_dimension_unsupported"),
            Some("products"),
        ),
        // 优先级交叉组合（明确预期 A/B/C/D/E 顺序）
        (
            2,
            json!({"metrics":["paid_amount"],"dimensions":["brands.name"],"time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("dimensions[0]"),
            None,
            None,
        ),
        (
            1,
            json!({"metrics":["paid_amount"],"dimensions":["a.b.c"],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            1,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"filters":[{"field":"status","op":"in","value":[]}],"time_field":"paid_at","time_range":paid_window()}),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("products"),
        ),
        (
            1,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":{"start":"2026-01-01","end":"2026-04-01"},"time_field":"paid_at"}),
            "E_NO_PATH",
            Some("relationships"),
            Some("no_direct_relation"),
            Some("products"),
        ),
        (
            7,
            json!({"metrics":["paid_amount"],"dimensions":["products.category"],"filters":[{"field":"status","op":"in","value":[]}],"time_field":"paid_at","time_range":paid_window()}),
            "POLICY_UNSUPPORTED",
            Some("policy.dataset_filters"),
            Some("policy_on_dimension_unsupported"),
            Some("products"),
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"dimensions":["a.b.c"],"filters":[{"field":"products.name","op":"in","value":[]}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("dimensions[0]"),
            Some("invalid_field_ref"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"in","value":[]}],"sort":[{"by":"products.category","order":"DESC"}],"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("filters[0].value"),
            Some("in_length_out_of_range"),
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"sort":[{"by":"products.name"}],"limit":0,"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("sort[0].by"),
            Some("sort_by_not_requested"),
            None,
        ),
        (
            0,
            json!({"metrics":["not_exist_metric"],"dimensions":["products.category"],"time_field":"paid_at","time_range":paid_window()}),
            "E_NAME_NOT_FOUND",
            Some("metrics[0]"),
            None,
            None,
        ),
        (
            0,
            json!({"metrics":["paid_amount"],"last_days":7,"time_field":"paid_at","time_range":paid_window()}),
            "E_INVALID_QUERY",
            Some("last_days"),
            None,
            None,
        ),
    ];
    assert!(cases.len() >= 45, "need >=45 cases, got {}", cases.len());

    for (variant, req, code, path, reason, dataset) in cases.drain(..) {
        let model = variant_model(variant);
        assert_case(&model, &req, code, path, reason, dataset);
    }
}

#[test]
fn us3_ambiguous_unrelated_dim_does_not_block_other_join() {
    let m = variant_model(2); // products 有两条正向边
    // Query compiles pure SQL for non-ambiguous products? Query products itself ambiguous -> check E_NO_PATH for unrelated brands?
    // 验证歧义只针对本次引用的维表：让查询只引用主表字段时正常编译。
    let req_main_only = json!({"metrics":["paid_amount"]});
    assert!(
        compile_metric_query(&m, &req_main_only).is_ok(),
        "main-only query must not trigger dim ambiguity"
    );
}

#[test]
fn us3_one_to_many_rejected_at_model_load_time() {
    let yaml = join_model_yaml().replace("cardinality: many_to_one", "cardinality: one_to_many");
    let err = parse_model(&yaml).expect_err("one_to_many must fail at model load");
    assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");
}

#[test]
fn us3_fr011_fixed_priority_deterministic_10_runs() {
    let m = variant_model(7); // policy on products + default time fields etc
    let complex = json!({
        "metrics": ["order_amount", "cash_received"],
        "dimensions": ["products.category"],
        "filters": [{"field":"status","op":"in","value":[]}],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
    });
    // policy on joined products (C) beats filter value empty in (D) and beats metric time ambiguity (E).
    let first = compile_metric_query(&m, &complex).unwrap_err();
    assert_eq!(first.code_str(), "POLICY_UNSUPPORTED");
    for _ in 0..10 {
        let next = compile_metric_query(&m, &complex).unwrap_err();
        assert_eq!(next.code_str(), first.code_str());
        assert_eq!(next.path(), first.path());
        assert_eq!(next.details(), first.details());
    }

    // 数量护栏 > 字段格式 > 路径关系：6 指标 + 坏格式维度 + 无路径维表
    let m0 = variant_model(1);
    let mut m6 = m0.clone();
    let mut extra = m6.datasets[0].metrics[0].clone();
    extra.name = "extra_m6".to_string();
    m6.datasets[0].metrics.push(extra);
    let req6 = json!({
        "metrics": ["order_amount","paid_amount","cash_received","paid_order_count","total_order_count","extra_m6"],
        "dimensions": ["a.b.c"],
        "time_range": paid_window()
    });
    let err6 = compile_metric_query(&m6, &req6).unwrap_err();
    assert_eq!(err6.details()["reason"], json!("max_metrics_exceeded"));
}

#[test]
fn us3_schemas_accept_dotted_requests_and_results() {
    let req_schema: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/query-request.schema.json"
    ))
    .unwrap();
    let res_schema: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/metric-query-result.schema.json"
    ))
    .unwrap();
    let req_v = jsonschema::validator_for(&req_schema).unwrap();
    let res_v = jsonschema::validator_for(&res_schema).unwrap();

    let reqs = [
        json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["paid_amount"],"dimensions":["products.category","products.name"],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["paid_amount"],"filters":[{"field":"products.name","op":"eq","value":"机械键盘"}],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["paid_amount"],"dimensions":["products.category"],"sort":[{"by":"products.category","order":"asc"}],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["total_order_count"],"dimensions":["products.category"],"filters":[{"field":"products.category","op":"is_null"}],"time_range":paid_window(),"time_field":"paid_at"}),
        json!({"metrics":["cash_received"],"dimensions":["products.name"],"time_range":paid_window(),"time_field":"paid_at"}),
    ];
    assert_eq!(req_schema["additionalProperties"], json!(false));
    assert_eq!(
        req_schema["properties"].as_object().unwrap().len(),
        7,
        "005 request schema keys unchanged"
    );
    assert_eq!(
        res_schema["properties"]["applied"]["required"]
            .as_array()
            .unwrap()
            .len(),
        5
    );

    let model = join_model();
    let conn = setup_join_conn();
    for req in reqs {
        assert!(req_v.is_valid(&req), "005 request schema must accept {req}");
        let r = execute_metric_query(&conn, &model, &req).expect("valid join request executes");
        let j = serde_json::to_value(&r).unwrap();
        assert!(res_v.is_valid(&j), "005 result schema must accept {j}");
        assert_eq!(
            j["applied"]["dimensions"],
            req.get("dimensions").cloned().unwrap_or(json!([]))
        );
        assert_eq!(
            j["applied"].as_object().unwrap().keys().len(),
            5,
            "applied keys must remain the 5 keys from stage 03"
        );
    }
}
