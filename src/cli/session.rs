use std::io::{BufRead, Write};

use duckdb::DuckdbConnectionManager;
use r2d2::Pool;
use serde_json::Value;
use thiserror::Error;

use super::error::{CliError, to_error_response};
use crate::config::MySqlConnectionConfig;
use crate::datasource::mysql_source::CATALOG_ALIAS;
use crate::datasource::query::execute_compiled_on_pool;
use crate::dsl::{QueryDsl, parse_query_dsl};
use crate::model::QueryResult;
use crate::query::{generate_query_id, resolve_query_id};
use crate::sql_compiler::compile_dsl_sql;

/// 会话协议与入参校验层的领域错误（只表达信封与 DSL 语义，不含对外响应 DTO）。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SessionError {
    #[error("{0}")]
    MalformedJson(String),
    #[error("{0}")]
    InvalidRequest(String),
    #[error("{0}")]
    InvalidQuery(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum LineAction {
    Ignore,
    Quit,
    Respond(String),
}

enum SessionCommand {
    Ignore,
    Quit,
    Search { query_id: String, dsl: QueryDsl },
}

struct SessionFailure {
    error: SessionError,
    response_query_id: String,
}

fn failure(error: SessionError, response_query_id: impl Into<String>) -> SessionFailure {
    SessionFailure {
        error,
        response_query_id: response_query_id.into(),
    }
}

fn parse_session_command(raw_line: &str) -> Result<SessionCommand, SessionFailure> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return Ok(SessionCommand::Ignore);
    }
    if trimmed == "quit" || trimmed == "exit" {
        return Ok(SessionCommand::Quit);
    }

    let value: Value = serde_json::from_str(trimmed).map_err(|e| {
        failure(
            SessionError::MalformedJson(format!("invalid JSON: {e}")),
            generate_query_id(),
        )
    })?;
    let Some(obj) = value.as_object() else {
        return Err(failure(
            SessionError::InvalidRequest("request must be a JSON object".to_string()),
            generate_query_id(),
        ));
    };

    let assoc_qid = obj
        .get("query_id")
        .and_then(|v| v.as_str())
        .filter(|s| resolve_query_id(Some(s)).is_ok())
        .map(str::to_string)
        .unwrap_or_else(generate_query_id);

    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "action" | "query" | "query_id"))
    {
        return Err(failure(
            SessionError::InvalidRequest(
                "unknown envelope field (allowed: action, query, query_id)".to_string(),
            ),
            assoc_qid,
        ));
    }

    match obj.get("action").and_then(|v| v.as_str()) {
        Some("quit") => {
            if obj.contains_key("query") {
                return Err(failure(
                    SessionError::InvalidRequest("quit action must not carry query".to_string()),
                    assoc_qid,
                ));
            }
            Ok(SessionCommand::Quit)
        }
        Some("search") => {
            let query_id = match obj.get("query_id") {
                None => generate_query_id(),
                Some(Value::String(s)) => match resolve_query_id(Some(s)) {
                    Ok(valid) => valid,
                    Err(_) => {
                        return Err(failure(
                            SessionError::InvalidRequest(
                                "query_id must be 1..=64 chars from [A-Za-z0-9_-]".to_string(),
                            ),
                            generate_query_id(),
                        ));
                    }
                },
                Some(_) => {
                    return Err(failure(
                        SessionError::InvalidRequest("query_id must be a string".to_string()),
                        generate_query_id(),
                    ));
                }
            };
            let Some(query_val) = obj.get("query").filter(|v| v.is_object()) else {
                return Err(failure(
                    SessionError::InvalidRequest("query must be a JSON object".to_string()),
                    query_id,
                ));
            };
            let query_json = serde_json::to_string(query_val).unwrap_or_default();
            let dsl = parse_query_dsl(&query_json)
                .map_err(|e| failure(SessionError::InvalidQuery(e.message), query_id.clone()))?;
            Ok(SessionCommand::Search { query_id, dsl })
        }
        _ => Err(failure(
            SessionError::InvalidRequest("action must be 'search' or 'quit'".to_string()),
            assoc_qid,
        )),
    }
}

fn serialize_response<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| {
        "{\"schema_version\":\"1.0\",\"query_id\":\"q_fallback\",\"error\":{\"code\":\"QUERY_EXECUTION_FAILED\",\"message\":\"serialization failed\",\"retryable\":false}}"
            .to_string()
    })
}

enum SessionOutcome {
    Ignore,
    Quit,
    Done {
        query_id: String,
        result: Result<QueryResult, CliError>,
    },
}

fn execute_search(
    pool: &Pool<DuckdbConnectionManager>,
    dsl: QueryDsl,
    query_id: String,
) -> Result<QueryResult, CliError> {
    let compiled = compile_dsl_sql(&dsl, &[CATALOG_ALIAS, dsl.from.as_str()])?;
    let rows = execute_compiled_on_pool(pool, &compiled)?;
    let row_count = rows.len() as u64;
    Ok(QueryResult {
        schema_version: "1.0".to_string(),
        query_id,
        source_table: dsl.from,
        row_count,
        rows,
        executed_sql: compiled.sql,
    })
}

fn handle_line(pool: &Pool<DuckdbConnectionManager>, raw_line: &str) -> SessionOutcome {
    let cmd = match parse_session_command(raw_line) {
        Ok(cmd) => cmd,
        Err(f) => {
            return SessionOutcome::Done {
                query_id: f.response_query_id,
                result: Err(f.error.into()),
            };
        }
    };

    match cmd {
        SessionCommand::Ignore => SessionOutcome::Ignore,
        SessionCommand::Quit => SessionOutcome::Quit,
        SessionCommand::Search { query_id, dsl } => {
            let result = execute_search(pool, dsl, query_id.clone());
            SessionOutcome::Done { query_id, result }
        }
    }
}

fn respond_with<T: serde::Serialize>(value: &T) -> LineAction {
    LineAction::Respond(serialize_response(value))
}

pub fn process_line(
    pool: &Pool<DuckdbConnectionManager>,
    cfg: &MySqlConnectionConfig,
    raw_line: &str,
) -> LineAction {
    match handle_line(pool, raw_line) {
        SessionOutcome::Ignore => LineAction::Ignore,
        SessionOutcome::Quit => LineAction::Quit,
        SessionOutcome::Done {
            result: Ok(result), ..
        } => respond_with(&result),
        SessionOutcome::Done {
            query_id,
            result: Err(err),
        } => respond_with(&to_error_response(&err, query_id, &cfg.password)),
    }
}

pub fn run_session<R: BufRead, W: Write>(
    pool: &Pool<DuckdbConnectionManager>,
    cfg: &MySqlConnectionConfig,
    reader: R,
    writer: &mut W,
    show_prompt: bool,
) -> u8 {
    for line_result in reader.lines() {
        if show_prompt {
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(b"agentic-query> ");
            let _ = err.flush();
        }
        let line = match line_result {
            Ok(l) => l,
            Err(_) => return 1,
        };
        match process_line(pool, cfg, &line) {
            LineAction::Ignore => {}
            LineAction::Quit => return 0,
            LineAction::Respond(json) => {
                if writer
                    .write_all(json.as_bytes())
                    .and_then(|_| writer.write_all(b"\n"))
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    return 1;
                }
            }
        }
    }
    0
}
