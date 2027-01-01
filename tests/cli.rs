use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_agentic-query")
}

fn run(args: &[&str]) -> (i32, Value, String) {
    let out = Command::new(bin())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AI_SEARCH_MYSQL_PASSWORD", "SuperSecretPw123!")
        .output()
        .expect("run cli");
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf8 stderr");
    let code = out.status.code().expect("exit code");
    let v: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout not valid JSON ({e}): {stdout}\nstderr: {stderr}"));
    (code, v, format!("{stdout}{stderr}"))
}

#[test]
fn dsl_schema_command_outputs_valid_schema_without_mysql_params() {
    let out = Command::new(bin())
        .arg("dsl-schema")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    let schema: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(schema["additionalProperties"], json!(false));
    assert!(schema["properties"]["filter"].is_object());
}

#[test]
fn invalid_cli_arguments_return_exit_2_and_json_error() {
    for args in [
        vec!["search"],
        vec![
            "search",
            "--user",
            "u",
            "--database",
            "d",
            "--query",
            "{\"from\":\"t\"}",
            "--query-file",
            "x.json",
        ],
        vec!["search", "--bogus-flag"],
        vec![
            "search",
            "--user",
            "u",
            "--database",
            "d",
            "--query",
            "{\"from\":\"t\"}",
            "--query-id",
            "bad id",
        ],
    ] {
        let (code, v, _) = run(&args);
        assert_eq!(code, 2, "args: {args:?}, v: {v}");
        assert!(v.get("error").is_some());
        assert_eq!(
            v["error"]["code"],
            json!("INVALID_ARGUMENT"),
            "args: {args:?}"
        );
    }
}

#[test]
fn invalid_dsl_is_rejected_before_any_mysql_connection() {
    let start = std::time::Instant::now();
    let (code, v, combined) = run(&[
        "search",
        "--host",
        "203.0.113.1",
        "--port",
        "3306",
        "--user",
        "u",
        "--database",
        "d",
        "--query",
        r#"{"from":"t","filters":[{"field":"x","op":"eq","value":"1"}]}"#,
    ]);
    assert_eq!(code, 2);
    assert_eq!(v["error"]["code"], json!("INVALID_DSL"));
    assert!(v["error"]["message"].as_str().unwrap().contains("filters"));
    assert!(!combined.contains("SuperSecretPw123!"));
    assert!(
        start.elapsed().as_secs() < 5,
        "DSL must fail before network connect"
    );
}

#[test]
fn non_json_dsl_and_file_stdin_modes() {
    let (code, v, _) = run(&[
        "search",
        "--user",
        "u",
        "--database",
        "d",
        "--query",
        "not json",
    ]);
    assert_eq!(code, 2);
    assert_eq!(v["error"]["code"], json!("INVALID_DSL"));

    let out = Command::new(bin())
        .args([
            "search",
            "--user",
            "u",
            "--database",
            "d",
            "--query-file",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"{\"from\":\"t\",\"filters\":[]}")
                .unwrap();
            child.wait_with_output()
        })
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], json!("INVALID_DSL"));
}

fn run_session_cmd(args: &[&str], stdin_text: &str) -> std::process::Output {
    use std::io::Write;
    let mut child = Command::new(bin())
        .args(args)
        .env_remove("MYSQL_USER")
        .env_remove("MYSQL_DATABASE")
        .env("AI_SEARCH_MYSQL_PASSWORD", "SuperSecretPw123!")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn session cli");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(stdin_text.as_bytes()).unwrap();
    }
    child.wait_with_output().expect("wait session cli")
}

#[test]
fn session_invalid_arguments_return_exit_2() {
    for args in [
        vec!["session"],
        vec!["session", "--user", "u"],
        vec!["session", "--user", "u", "--database", "d", "--port", "0"],
        vec![
            "session",
            "--user",
            "u",
            "--database",
            "d",
            "--memory-limit",
            "bad",
        ],
        vec![
            "session",
            "--user",
            "u",
            "--database",
            "d",
            "--query",
            "{\"from\":\"t\"}",
        ],
    ] {
        let out = run_session_cmd(&args, "quit\n");
        assert_eq!(out.status.code(), Some(2), "args: {args:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        let v: Value = serde_json::from_str(stdout.trim()).expect("valid error json");
        assert_eq!(
            v["error"]["code"],
            json!("INVALID_ARGUMENT"),
            "args: {args:?}"
        );
        assert!(!stdout.contains("SuperSecretPw123!"));
    }
}

#[test]
fn session_init_failure_exits_without_consuming_stdin() {
    let out = run_session_cmd(
        &[
            "session",
            "--host",
            "127.0.0.1",
            "--port",
            "1",
            "--user",
            "u",
            "--database",
            "d",
        ],
        "{\"action\":\"search\",\"query\":{\"from\":\"t\"}}\nquit\n",
    );
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.trim_end().lines().collect();
    assert_eq!(lines.len(), 1, "expected single init error line: {stdout}");
    let v: Value = serde_json::from_str(lines[0]).expect("valid error json");
    assert_eq!(v["schema_version"], json!("1.0"));
    assert!(v["error"]["code"].is_string());
    assert!(v["error"]["retryable"].is_boolean());
    assert!(!stdout.contains("SuperSecretPw123!"));
}

#[test]
fn session_non_tty_keeps_stderr_free_of_prompt_and_stdout_json_only() {
    for args in [
        vec!["session", "--user", "u"],
        vec![
            "session",
            "--host",
            "127.0.0.1",
            "--port",
            "1",
            "--user",
            "u",
            "--database",
            "d",
        ],
    ] {
        let out = run_session_cmd(&args, "quit\n");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            !stderr.contains("agentic-query>"),
            "prompt leaked to stderr: {stderr}"
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            !stdout.contains("agentic-query>"),
            "prompt leaked to stdout"
        );
        for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
            let v: Value = serde_json::from_str(line).expect("stdout line is valid JSON");
            assert!(v.get("error").is_some() || v.get("rows").is_some());
        }
    }
}
