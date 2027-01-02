mod metric_query_support;

use std::process::{Command, Output};

use metric_query_support::{sample_orders_csv, time_model_yaml, write_demo_files};
use serde_json::{Value, json};

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semantic-demo"))
        .args(args)
        .output()
        .expect("spawn semantic-demo binary")
}

fn result_validator() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/metric-query-result.schema.json"
    ))
    .unwrap();
    jsonschema::validator_for(&schema).expect("schema compiles")
}

#[test]
fn us3_cli_success_inline_query_and_json_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (model_p, csv_p) =
        write_demo_files(tmp.path(), &time_model_yaml(true), &sample_orders_csv());
    let ms = model_p.to_str().unwrap();
    let cs = csv_p.to_str().unwrap();

    let q = json!({
        "metrics": ["cash_received", "paid_amount"],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"}
    });
    let q_inline = q.to_string();

    let qfile = tmp.path().join("q.json");
    std::fs::write(&qfile, serde_json::to_string_pretty(&q).unwrap()).unwrap();
    let qfs = qfile.to_str().unwrap();

    let validator = result_validator();
    for q_arg in [q_inline.as_str(), qfs] {
        let out = run_cli(&["--model", ms, "--csv", cs, "--query", q_arg]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "expected exit 0, got {:?}, stdout={}, stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value =
            serde_json::from_slice(&out.stdout).expect("stdout is one clean JSON document");
        assert!(v.is_object() && v.get("rows").is_some() && v.get("applied").is_some());
        assert!(validator.is_valid(&v), "CLI result must pass schema: {v}");
        assert_eq!(v["row_count"], json!(1));
        assert_eq!(v["columns"], json!(["cash_received", "paid_amount"]));
        let row = v["rows"][0].as_array().unwrap();
        assert!((row[0].as_f64().unwrap() - 300.0).abs() < 1e-9);
        assert!((row[1].as_f64().unwrap() - 380.0).abs() < 1e-9);
        assert_eq!(
            v["applied"]["time"]["by_dataset"]["orders"],
            json!("paid_at")
        );
    }
}

#[test]
fn us3_cli_success_csv_null_and_extra_column_and_no_window() {
    let tmp = tempfile::tempdir().unwrap();
    let base_csv = sample_orders_csv();
    let with_extra: String = base_csv
        .lines()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                format!("{line},extra_note")
            } else {
                format!("{line},memo{i}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";

    // 1) 显式按 paid_at 窗口 12-01..12-05 过滤：O5 的 NULL paid_at 被排除，非测试非空 paid_at 恰有 O1/O2/O4/O6 四行。
    let (model_p1, csv_p1) = write_demo_files(tmp.path(), &time_model_yaml(false), &with_extra);
    let req_paid = json!({
        "metrics": ["total_order_count"],
        "time_field": "paid_at",
        "time_range": {"start": "2026-12-01", "end": "2026-12-05"}
    });
    let out1 = run_cli(&[
        "--model",
        model_p1.to_str().unwrap(),
        "--csv",
        csv_p1.to_str().unwrap(),
        "--query",
        &req_paid.to_string(),
    ]);
    assert_eq!(
        out1.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out1.stdout)
    );
    let v1: Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(
        v1["rows"][0][0],
        json!(4),
        "O5 NULL paid_at must be excluded: {v1}"
    );
    assert_eq!(v1["columns"], json!(["total_order_count"]));

    // 2) require_time_range=false 无时间窗查询：退出码 0 且 applied.time 为 null 并过 Schema。
    let (model_p2, csv_p2) = write_demo_files(tmp.path(), &time_model_yaml(false), &with_extra);
    let out2 = run_cli(&[
        "--model",
        model_p2.to_str().unwrap(),
        "--csv",
        csv_p2.to_str().unwrap(),
        "--query",
        r#"{"metrics":["cash_received"]}"#,
    ]);
    assert_eq!(
        out2.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out2.stdout)
    );
    let v2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(v2["applied"]["time"], Value::Null);
    assert!(result_validator().is_valid(&v2));
}

#[test]
fn us3_cli_error_matrix_exact_codes_exit2_and_single_json() {
    let tmp = tempfile::tempdir().unwrap();

    struct Case {
        name: &'static str,
        model_yaml: String,
        query: String,
        extra_args: Vec<String>,
        drop_model_flag: bool,
        missing_csv: bool,
        expected_code: &'static str,
        expected_reason: Option<&'static str>,
    }

    let bad_tr_time_range_91 = json!({
        "metrics":["order_amount"],
        "time_range":{"start":"2026-01-01","end":"2026-04-01"}
    })
    .to_string();

    let cases = vec![
        Case {
            name: "unknown_metric",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["not_exist"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "E_NAME_NOT_FOUND",
            expected_reason: None,
        },
        Case {
            name: "time_field_ambiguous",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["order_amount","cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "TIME_FIELD_AMBIGUOUS",
            expected_reason: None,
        },
        Case {
            name: "span_exceeded",
            model_yaml: time_model_yaml(true),
            query: bad_tr_time_range_91,
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "TIME_RANGE_EXCEEDS_LIMIT",
            expected_reason: None,
        },
        Case {
            name: "bad_date",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["order_amount"],"time_range":{"start":"2026-02-30","end":"2026-03-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "TIME_RANGE_INVALID",
            expected_reason: None,
        },
        Case {
            name: "missing_csv",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: true,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("csv_load_failed"),
        },
        Case {
            name: "missing_model_file",
            model_yaml: String::new(),
            query: r#"{"metrics":["cash_received"]}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: true,
            missing_csv: false,
            expected_code: "MODEL_PARSE_ERROR",
            expected_reason: Some("model_file_io"),
        },
        Case {
            name: "invalid_model_yaml_unknown_key",
            model_yaml: format!("{}\nturst: {{}}\n", time_model_yaml(true)),
            query: r#"{"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "MODEL_PARSE_ERROR",
            expected_reason: None,
        },
        Case {
            name: "query_inline_invalid_json",
            model_yaml: time_model_yaml(true),
            query: "{not valid json".to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("query_json_invalid"),
        },
        Case {
            name: "missing_model_flag",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["cash_received"]}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: true,
            missing_csv: false,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("cli_arguments"),
        },
        Case {
            name: "unknown_db_flag",
            model_yaml: time_model_yaml(true),
            query: r#"{"metrics":["cash_received"]}"#.to_string(),
            extra_args: vec!["--db".to_string(), "/tmp/nonexistent-db-file.db".to_string()],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("cli_arguments"),
        },
        Case {
            name: "multi_segment_source",
            model_yaml: time_model_yaml(true).replace("source: orders", "source: catalog.orders"),
            query: r#"{"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"}}"#.to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("csv_source_not_single_table"),
        },
        Case {
            name: "query_file_missing",
            model_yaml: time_model_yaml(true),
            query: tmp.path().join("nonexistent_q_xyz.json").to_string_lossy().to_string(),
            extra_args: vec![],
            drop_model_flag: false,
            missing_csv: false,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("query_file_io"),
        },
    ];

    for (i, c) in cases.into_iter().enumerate() {
        let dir = tmp.path().join(format!("case_{i}_{}", c.name));
        std::fs::create_dir_all(&dir).unwrap();
        let model_p = dir.join("model.yaml");
        if !c.model_yaml.is_empty() {
            std::fs::write(&model_p, &c.model_yaml).unwrap();
        }
        let csv_p = if c.missing_csv {
            dir.join("no_such_orders.csv")
        } else {
            let p = dir.join("orders.csv");
            std::fs::write(&p, sample_orders_csv()).unwrap();
            p
        };

        let mut argv: Vec<String> = Vec::new();
        if !c.drop_model_flag || c.name == "missing_model_file" {
            argv.push("--model".into());
            argv.push(model_p.to_string_lossy().to_string());
        }
        argv.push("--csv".into());
        argv.push(csv_p.to_string_lossy().to_string());
        argv.push("--query".into());
        argv.push(c.query.clone());
        argv.extend(c.extra_args.iter().cloned());

        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let out = run_cli(&refs);
        let stdout_str = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(2),
            "case {} expected exit 2, got {:?}, stdout={stdout_str}, stderr={}",
            c.name,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "case {} stdout not single clean JSON: {e}, raw={stdout_str}",
                c.name
            )
        });
        let obj = v.as_object().expect("error payload is object");
        assert_eq!(
            obj.get("code").and_then(Value::as_str),
            Some(c.expected_code),
            "case {} payload={v}",
            c.name
        );
        assert!(
            obj.get("message")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
            "case {} non-empty message",
            c.name
        );
        assert!(
            obj.get("details").is_some_and(Value::is_object),
            "case {} details must be object: {v}",
            c.name
        );
        assert_eq!(v["retryable"], json!(false), "case {}", c.name);
        if let Some(reason) = c.expected_reason {
            assert_eq!(
                v["details"]["reason"],
                json!(reason),
                "case {} reason mismatch: {v}",
                c.name
            );
        }
    }
}
