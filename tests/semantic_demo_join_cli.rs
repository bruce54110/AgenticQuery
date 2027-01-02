mod metric_join_support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use metric_join_support::{join_model_yaml, orders_csv, products_csv_dup};
use serde_json::{Value, json};

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semantic-demo"))
        .args(args)
        .output()
        .expect("spawn semantic-demo binary")
}

fn write_bundle(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let mp = dir.join("model.yaml");
    let op = dir.join("orders.csv");
    let pp = dir.join("products.csv");
    std::fs::write(&mp, join_model_yaml()).unwrap();
    std::fs::write(&op, orders_csv()).unwrap();
    std::fs::write(&pp, products_csv_dup()).unwrap();
    (mp, op, pp)
}

fn result_validator() -> jsonschema::Validator {
    let s: Value = serde_json::from_str(include_str!(
        "../specs/005-time-and-guardrails/contracts/metric-query-result.schema.json"
    ))
    .unwrap();
    jsonschema::validator_for(&s).unwrap()
}

#[test]
fn us3_cli_dim_csv_grouping_returns_300_not_600_and_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let (mp, op, pp) = write_bundle(tmp.path());
    let ms = mp.to_str().unwrap();
    let os = op.to_str().unwrap();
    let ps = pp.to_str().unwrap();

    let q = json!({
        "metrics": ["paid_amount"],
        "dimensions": ["products.category"],
        "time_range": {"start": "2026-12-01", "end": "2026-12-02"},
        "time_field": "paid_at"
    });
    let q_inline = q.to_string();
    let qfile = tmp.path().join("join_q.json");
    std::fs::write(&qfile, &q_inline).unwrap();
    let qfs = qfile.to_str().unwrap();

    for q_arg in [q_inline.as_str(), qfs] {
        let out = run_cli(&[
            "--model",
            ms,
            "--csv",
            os,
            "--dim-csv",
            &format!("products={ps}"),
            "--query",
            q_arg,
        ]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "expected 0, got {:?}: stdout={} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).expect("single JSON on stdout");
        assert!(result_validator().is_valid(&v), "result schema failed: {v}");
        assert_eq!(v["columns"], json!(["products.category", "paid_amount"]));
        assert_eq!(v["applied"]["dimensions"], json!(["products.category"]));
        let rows = v["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let digital = rows.iter().find(|r| r[0] == json!("数码")).unwrap();
        let home = rows.iter().find(|r| r[0] == json!("家居")).unwrap();
        assert!(
            (digital[1].as_f64().unwrap() - 300.0).abs() < 1e-9,
            "must be 300 not 600: {digital}"
        );
        assert!((home[1].as_f64().unwrap() - 80.0).abs() < 1e-9);
    }
}

#[test]
fn us3_cli_dim_csv_path_with_equals_and_main_only_compat() {
    let tmp = tempfile::tempdir().unwrap();
    let (mp, op, _pp) = write_bundle(tmp.path());
    let special = tmp.path().join("prod=special.csv");
    std::fs::write(&special, products_csv_dup()).unwrap();
    let special_str = special.to_str().unwrap();

    let q = json!({"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"time_field":"paid_at"});
    let out = run_cli(&[
        "--model",
        mp.to_str().unwrap(),
        "--csv",
        op.to_str().unwrap(),
        "--dim-csv",
        &format!("products={special_str}"),
        "--query",
        &q.to_string(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "path with '=' must work: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 不传 --dim-csv 的纯主表查询与 03 兼容。
    let q_main = r#"{"metrics":["cash_received"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"time_field":"paid_at"}"#;
    let out2 = run_cli(&[
        "--model",
        mp.to_str().unwrap(),
        "--csv",
        op.to_str().unwrap(),
        "--query",
        q_main,
    ]);
    assert_eq!(out2.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert!((v["rows"][0][0].as_f64().unwrap() - 300.0).abs() < 1e-9);
}

#[test]
fn us3_cli_dim_csv_error_matrix_exact_reasons_and_exit2() {
    let tmp = tempfile::tempdir().unwrap();
    let ps_val = tmp.path().join("p.csv").to_str().unwrap().to_string();
    let main_q = r#"{"metrics":["paid_amount"],"dimensions":["products.category"],"time_range":{"start":"2026-12-01","end":"2026-12-02"},"time_field":"paid_at"}"#;

    struct ErrCase {
        label: &'static str,
        dim_csv_args: Vec<String>,
        query: &'static str,
        model_yaml_replace: Option<(&'static str, &'static str)>,
        expected_code: &'static str,
        expected_reason: Option<&'static str>,
        expected_dataset: Option<&'static str>,
    }

    let cases = vec![
        ErrCase {
            label: "no_equals",
            dim_csv_args: vec!["products".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("dim_csv_invalid_format"),
            expected_dataset: None,
        },
        ErrCase {
            label: "empty_key",
            dim_csv_args: vec!["=/tmp/x.csv".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("dim_csv_invalid_format"),
            expected_dataset: None,
        },
        ErrCase {
            label: "empty_path",
            dim_csv_args: vec!["products=".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("dim_csv_invalid_format"),
            expected_dataset: None,
        },
        ErrCase {
            label: "space_key",
            dim_csv_args: vec![" products=/tmp/x.csv".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("dim_csv_invalid_format"),
            expected_dataset: None,
        },
        ErrCase {
            label: "unknown_key_missing_csv",
            dim_csv_args: vec!["unknown_ds=/nonexistent_dir_xyz/u.csv".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("unknown_demo_dataset"),
            expected_dataset: Some("unknown_ds"),
        },
        ErrCase {
            label: "main_key",
            dim_csv_args: vec!["orders=/nonexistent_orders.csv".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("unknown_demo_dataset"),
            expected_dataset: Some("orders"),
        },
        ErrCase {
            label: "dup_key",
            dim_csv_args: vec![
                "products=/nonexistent_a.csv".into(),
                "products=/nonexistent_b.csv".into(),
            ],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("dim_csv_invalid_format"),
            expected_dataset: Some("products"),
        },
        ErrCase {
            label: "missing_csv_for_valid_key",
            dim_csv_args: vec!["products=/nonexistent_dir_xyz/real_missing.csv".into()],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("csv_load_failed"),
            expected_dataset: None,
        },
        ErrCase {
            label: "missing_dim_csv_for_dim_query",
            dim_csv_args: vec![],
            query: main_q,
            model_yaml_replace: None,
            expected_code: "QUERY_EXECUTION_FAILED",
            expected_reason: None,
            expected_dataset: None,
        },
        ErrCase {
            label: "multi_segment_dim_source",
            dim_csv_args: vec![format!("products={ps_val}")],
            query: main_q,
            model_yaml_replace: Some((
                "  - name: products\n    source: products",
                "  - name: products\n    source: catalog.products",
            )),
            expected_code: "E_INVALID_QUERY",
            expected_reason: Some("csv_source_not_single_table"),
            expected_dataset: None,
        },
    ];
    assert_eq!(cases.len(), 10);

    for (i, c) in cases.into_iter().enumerate() {
        let dir = tmp.path().join(format!("err_{i}_{}", c.label));
        std::fs::create_dir_all(&dir).unwrap();
        let yaml = match c.model_yaml_replace {
            Some((from, to)) => join_model_yaml().replace(from, to),
            None => join_model_yaml(),
        };
        let (mp, op, _) = {
            let mp = dir.join("model.yaml");
            let op = dir.join("orders.csv");
            std::fs::write(&mp, yaml).unwrap();
            std::fs::write(&op, orders_csv()).unwrap();
            (mp, op, ())
        };
        let mut argv = vec![
            "--model".to_string(),
            mp.to_str().unwrap().to_string(),
            "--csv".to_string(),
            op.to_str().unwrap().to_string(),
        ];
        for d in &c.dim_csv_args {
            argv.push("--dim-csv".to_string());
            argv.push(d.clone());
        }
        argv.push("--query".to_string());
        argv.push(c.query.to_string());

        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let out = run_cli(&refs);
        let raw = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(2),
            "case {} expected exit 2, got {:?}, stdout={raw}",
            c.label,
            out.status.code()
        );
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("case {} bad stdout JSON: {e}, raw={raw}", c.label));
        assert_eq!(
            v["code"],
            json!(c.expected_code),
            "case {} payload={v}",
            c.label
        );
        assert!(v["message"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            v["details"].is_object(),
            "case {} details must be object: {v}",
            c.label
        );
        assert_eq!(v["retryable"], json!(false));
        if let Some(r) = c.expected_reason {
            assert_eq!(
                v["details"]["reason"],
                json!(r),
                "case {} reason mismatch: {v}",
                c.label
            );
        }
        if let Some(d) = c.expected_dataset {
            assert_eq!(
                v["details"]["dataset"],
                json!(d),
                "case {} dataset mismatch: {v}",
                c.label
            );
        }
    }
}
