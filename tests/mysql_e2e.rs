use agentic_query::{MySqlConnectionConfig, execute_query, parse_query_dsl};

fn test_config() -> Option<MySqlConnectionConfig> {
    let user = std::env::var("AI_SEARCH_MYSQL_TEST_USER").ok()?;
    let password = std::env::var("AI_SEARCH_MYSQL_TEST_PASSWORD").ok()?;
    let db = std::env::var("AI_SEARCH_MYSQL_TEST_DB").ok()?;
    let host = std::env::var("AI_SEARCH_MYSQL_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("AI_SEARCH_MYSQL_TEST_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3306);
    Some(MySqlConnectionConfig::new(host, port, user, db, password))
}

#[test]
fn mysql_e2e_when_credentials_present() {
    let Some(cfg) = test_config() else {
        eprintln!(
            "SKIP mysql_e2e: set AI_SEARCH_MYSQL_TEST_USER, AI_SEARCH_MYSQL_TEST_PASSWORD, AI_SEARCH_MYSQL_TEST_DB to run live MySQL tests"
        );
        return;
    };

    let dsl = parse_query_dsl(r#"{"from":"articles","limit":10}"#).unwrap();
    let res =
        execute_query(&dsl, &cfg, Some("e2e_ping")).expect("basic query against MySQL articles");
    assert!(res.row_count <= 10);
    assert_eq!(res.schema_version, "1.0");
    assert!(res.executed_sql.contains("?") || !res.executed_sql.is_empty());

    let kw_dsl = parse_query_dsl(
        r#"{"from":"articles","match":{"fields":["title","body"],"query":"DuckDB"},"limit":10}"#,
    )
    .unwrap();
    let kw_res = execute_query(&kw_dsl, &cfg, None).expect("keyword DSL query");
    let ids: Vec<serde_json::Value> = kw_res.rows.iter().map(|r| r["id"].clone()).collect();
    assert!(
        ids.contains(&serde_json::json!(2)),
        "expected id=2 in {ids:?}"
    );

    // Read-only & error redaction check
    let bad_cfg = MySqlConnectionConfig::new(
        cfg.host.clone(),
        cfg.port,
        "definitely_missing_user_q9",
        cfg.database.clone(),
        cfg.password.clone(),
    );
    let err = execute_query(&dsl, &bad_cfg, None).expect_err("bad user must fail");
    if !cfg.password.is_empty() {
        assert!(!format!("{err:?} {}", err.message).contains(&cfg.password));
    }
}

#[test]
fn mysql_session_e2e_when_credentials_present() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let Some(cfg) = test_config() else {
        eprintln!(
            "SKIP mysql_session_e2e: set AI_SEARCH_MYSQL_TEST_USER, AI_SEARCH_MYSQL_TEST_PASSWORD, AI_SEARCH_MYSQL_TEST_DB to run live MySQL session tests"
        );
        return;
    };

    let mut child = Command::new(env!("CARGO_BIN_EXE_agentic-query"))
        .args([
            "session",
            "--host",
            &cfg.host,
            "--port",
            &cfg.port.to_string(),
        ])
        .env("MYSQL_USER", &cfg.user)
        .env("MYSQL_DATABASE", &cfg.database)
        .env("AI_SEARCH_MYSQL_PASSWORD", &cfg.password)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn session binary");

    {
        let mut stdin = child.stdin.take().unwrap();
        let input = concat!(
            "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":3},\"query_id\":\"s_one\"}\n",
            "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":5},\"query_id\":\"s_two\"}\n",
        );
        stdin.write_all(input.as_bytes()).unwrap();
    }

    let out = child.wait_with_output().expect("session output");
    assert!(
        out.status.success(),
        "session failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    if !cfg.password.is_empty() {
        assert!(!stdout.contains(&cfg.password), "password leaked in stdout");
        assert!(!stderr.contains(&cfg.password), "password leaked in stderr");
    }

    let lines: Vec<&str> = stdout.trim_end().lines().collect();
    assert_eq!(lines.len(), 2, "expected two result lines: {stdout}");
    let v1: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let v2: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(v1["query_id"], serde_json::json!("s_one"));
    assert_eq!(v2["query_id"], serde_json::json!("s_two"));
    assert!(
        v1["executed_sql"]
            .as_str()
            .unwrap()
            .contains("\"mysql_db\"")
    );
    assert!(v1["row_count"].as_u64().unwrap() <= 3);

    let home = std::env::var("HOME").unwrap_or_default();
    let secrets_dir = std::path::Path::new(&home).join(".duckdb/stored_secrets");
    if let Ok(entries) = std::fs::read_dir(&secrets_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.contains("search_mysql"),
                "persistent secret file left: {name}"
            );
            if entry.path().is_file()
                && !cfg.password.is_empty()
                && let Ok(content) = std::fs::read_to_string(entry.path())
            {
                assert!(
                    !content.contains(&cfg.password),
                    "password persisted in {name}"
                );
            }
        }
    }
}

#[test]
fn mysql_session_mixed_errors_continue_e2e() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let Some(cfg) = test_config() else {
        eprintln!("SKIP mysql_session_mixed_errors_continue_e2e: MySQL test env not set");
        return;
    };

    let mut child = Command::new(env!("CARGO_BIN_EXE_agentic-query"))
        .args([
            "session",
            "--host",
            &cfg.host,
            "--port",
            &cfg.port.to_string(),
        ])
        .env("MYSQL_USER", &cfg.user)
        .env("MYSQL_DATABASE", &cfg.database)
        .env("AI_SEARCH_MYSQL_PASSWORD", &cfg.password)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn session binary");

    {
        let mut stdin = child.stdin.take().unwrap();
        let input = concat!(
            "not json\n",
            "{\"action\":\"search\",\"query\":{\"from\":\"definitely_missing_table_qq9\"}}\n",
            "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":2},\"query_id\":\"after_err\"}\n",
        );
        stdin.write_all(input.as_bytes()).unwrap();
    }

    let out = child.wait_with_output().expect("session output");
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    if !cfg.password.is_empty() {
        assert!(!stdout.contains(&cfg.password));
        assert!(!stderr.contains(&cfg.password));
    }
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "stdout: {stdout}");
    assert_eq!(lines[0]["error"]["code"], serde_json::json!("INVALID_DSL"));
    assert!(lines[1].get("error").is_some());
    assert_eq!(lines[2]["query_id"], serde_json::json!("after_err"));
    assert!(lines[2].get("rows").is_some());
}
