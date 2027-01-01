use duckdb::DuckdbConnectionManager;
use r2d2::Pool;
use serde_json::Value;

use agentic_query::MySqlConnectionConfig;
use agentic_query::cli::session::{LineAction, process_line, run_session};

fn setup_pool() -> Pool<DuckdbConnectionManager> {
    let manager = DuckdbConnectionManager::memory().expect("manager");
    let pool = Pool::builder().max_size(1).build(manager).expect("pool");
    let conn = pool.get().expect("conn");
    conn.execute_batch(
        r#"
        ATTACH DATABASE ':memory:' AS mysql_db;
        CREATE TABLE "mysql_db"."articles" (id BIGINT, title VARCHAR, category VARCHAR);
        INSERT INTO "mysql_db"."articles" VALUES
            (1, 'Rust basics', 'tech'),
            (2, 'Cooking soup', 'food'),
            (3, 'Rust macros', 'tech'),
            (4, 'Gardening', 'life');
        CREATE TABLE "mysql_db"."orders" (id BIGINT, amount BIGINT);
        INSERT INTO "mysql_db"."orders" VALUES (10, 100), (20, 200), (30, 300);
        "#,
    )
    .expect("init tables");
    drop(conn);
    pool
}

#[test]
fn session_reuses_pool_across_multiple_queries_until_quit() {
    let pool = setup_pool();
    let cfg = MySqlConnectionConfig::new("127.0.0.1", 3306, "root", "mydb", "P'w123");

    let input = concat!(
        "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":2},\"query_id\":\"q_1\"}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"filter\":{\"field\":\"category\",\"op\":\"eq\",\"value\":\"tech\"},\"limit\":10},\"query_id\":\"q_2\"}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"orders\",\"limit\":1},\"query_id\":\"q_3\"}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"match\":{\"fields\":[\"title\"],\"query\":\"Rust\"},\"limit\":10},\"query_id\":\"q_4\"}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"orders\",\"limit\":10,\"offset\":1},\"query_id\":\"q_5\"}\n",
        "\n",
        "quit\n"
    );

    let mut out = Vec::new();
    let code = run_session(&pool, &cfg, input.as_bytes(), &mut out, false);
    assert_eq!(code, 0);

    let text = String::from_utf8(out).expect("utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "stdout lines: {text}");

    let expected_qids = ["q_1", "q_2", "q_3", "q_4", "q_5"];
    let mut rows_vec = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let v: Value = serde_json::from_str(line).expect("valid json line");
        assert_eq!(v["schema_version"], "1.0");
        assert_eq!(v["query_id"], expected_qids[i]);
        assert_eq!(
            v["source_table"],
            if i == 2 || i == 4 {
                "orders"
            } else {
                "articles"
            }
        );
        let sql = v["executed_sql"].as_str().unwrap();
        assert!(sql.contains("\"mysql_db\""));
        if i == 1 || i == 3 {
            assert!(
                sql.contains('?'),
                "filter/match query should bind params: {sql}"
            );
        }
        rows_vec.push(v["rows"].as_array().unwrap().clone());
    }
    assert_eq!(lines.len(), 5);
    assert_eq!(
        serde_json::from_str::<Value>(lines[0]).unwrap()["row_count"],
        2
    );
    assert_eq!(
        serde_json::from_str::<Value>(lines[1]).unwrap()["row_count"],
        2
    );
    assert_eq!(
        serde_json::from_str::<Value>(lines[3]).unwrap()["row_count"],
        2
    );
    assert_eq!(rows_vec[4].len(), 2);

    let conn = pool.get().unwrap();
    let mounted: i64 = conn
        .query_row(
            "SELECT count(*) FROM duckdb_databases() WHERE database_name = 'mysql_db'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        mounted, 1,
        "mysql_db catalog should be attached exactly once"
    );
}

fn assert_valid_qid(s: &str) -> bool {
    (1..=64).contains(&s.chars().count())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[test]
fn session_error_codes_and_non_interruption() {
    let pool = setup_pool();
    let cfg = MySqlConnectionConfig::new("127.0.0.1", 3306, "root", "mydb", "pwd");

    let long_qid = "a".repeat(65);
    let cases = vec![
        ("not json".to_string(), "INVALID_DSL"),
        ("{\"action\":\"search\"".to_string(), "INVALID_DSL"),
        (
            r#"{"action":"search","query":{"from":"a","filters":[]}}"#.to_string(),
            "INVALID_DSL",
        ),
        (
            r#"{"action":"search","query":{"from":"articles","limit":101}}"#.to_string(),
            "INVALID_DSL",
        ),
        ("[1,2]".to_string(), "INVALID_ARGUMENT"),
        ("123".to_string(), "INVALID_ARGUMENT"),
        ("{}".to_string(), "INVALID_ARGUMENT"),
        (r#"{"action":123}"#.to_string(), "INVALID_ARGUMENT"),
        (r#"{"action":"drop"}"#.to_string(), "INVALID_ARGUMENT"),
        (
            r#"{"action":"search","query":{"from":"articles"},"bogus":1}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"search","query":123}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"search","query":{"from":"articles"},"query_id":"bad id"}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"search","query":{"from":"articles"},"query_id":""}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
        (
            format!(
                r#"{{"action":"search","query":{{"from":"articles"}},"query_id":"{long_qid}"}}"#
            ),
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"quit","query":{}}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
        (
            r#"{"action":"quit","query":null}"#.to_string(),
            "INVALID_ARGUMENT",
        ),
    ];

    for (line, expected_code) in &cases {
        match process_line(&pool, &cfg, line) {
            LineAction::Respond(json) => {
                let v: Value = serde_json::from_str(&json).unwrap();
                assert_eq!(
                    v["error"]["code"], *expected_code,
                    "line: {line}, error: {v}"
                );
                assert_eq!(v["schema_version"], "1.0");
                let qid = v["query_id"].as_str().unwrap_or("");
                assert!(
                    assert_valid_qid(qid),
                    "bad response query_id '{qid}' for {line}"
                );
            }
            other => panic!("expected error response for {line}, got {other:?}"),
        }
    }

    match process_line(&pool, &cfg, r#"{"action":"bogus","query_id":"keep_me"}"#) {
        LineAction::Respond(json) => {
            let v: Value = serde_json::from_str(&json).unwrap();
            assert_eq!(v["query_id"], "keep_me");
        }
        other => panic!("expected response, got {other:?}"),
    }

    let stream = concat!(
        "not json\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":1},\"query_id\":\"ok1\"}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"no_such_table_xyz\"},\"query_id\":\"miss1\"}\n",
        "{\"action\":\"quit\",\"query\":{}}\n",
        "{\"action\":\"search\",\"query\":{\"from\":\"articles\",\"limit\":2},\"query_id\":\"ok2\"}\n"
    );
    let mut out = Vec::new();
    let code = run_session(&pool, &cfg, stream.as_bytes(), &mut out, false);
    assert_eq!(code, 0);
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 5, "stream: {text}");
    assert_eq!(lines[0]["error"]["code"], "INVALID_DSL");
    assert_eq!(lines[1]["query_id"], "ok1");
    assert_eq!(lines[1]["row_count"], 1);
    assert_eq!(lines[2]["error"]["code"], "QUERY_EXECUTION_FAILED");
    assert_eq!(lines[2]["error"]["retryable"], false);
    assert_eq!(lines[3]["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(lines[4]["query_id"], "ok2");
    assert_eq!(lines[4]["row_count"], 2);
}

struct CountingWriter {
    buf: Vec<u8>,
    flushes: usize,
}

impl std::io::Write for CountingWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

#[test]
fn session_stdout_schema_flush_and_password_redaction() {
    use jsonschema::{Draft, Validator};

    let schema_of = |raw: &str| -> Value { serde_json::from_str(raw).unwrap() };
    let result_schema = schema_of(include_str!("../schemas/query-result.schema.json"));
    let error_schema = schema_of(include_str!("../schemas/query-error.schema.json"));
    let result_validator: Validator = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(&result_schema)
        .unwrap();
    let error_validator: Validator = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(&error_schema)
        .unwrap();

    let pool = setup_pool();
    let password = "P'w123";
    let cfg = MySqlConnectionConfig::new("127.0.0.1", 3306, "root", "mydb", password);

    let input = format!(
        "  \n{{\"action\":\"search\",\"query\":{{\"from\":\"articles\",\"{password}\":1}}}}\n\
         {{\"action\":\"search\",\"query\":{{\"from\":\"no_table_here\"}}}}\n\
         {{\"action\":\"search\",\"query\":{{\"from\":\"articles\",\"limit\":1}}}}\n\
         {{\"action\":\"quit\"}}\n"
    );

    let mut writer = CountingWriter {
        buf: Vec::new(),
        flushes: 0,
    };
    let code = run_session(&pool, &cfg, input.as_bytes(), &mut writer, false);
    assert_eq!(code, 0);

    let text = String::from_utf8(writer.buf).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "expected 3 responses: {text}");
    assert!(writer.flushes >= lines.len(), "expected flush per response");
    assert!(!text.contains(password), "password leaked: {text}");
    assert!(
        !text.contains("P''w123"),
        "sql-escaped password leaked: {text}"
    );

    for line in &lines {
        assert!(!line.trim().is_empty());
        let v: Value = serde_json::from_str(line).unwrap();
        if v.get("error").is_some() {
            assert!(error_validator.is_valid(&v), "error schema failed: {v}");
        } else {
            assert!(result_validator.is_valid(&v), "result schema failed: {v}");
        }
    }
}
