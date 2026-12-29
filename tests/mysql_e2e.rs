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
