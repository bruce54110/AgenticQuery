use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::config::MySqlConnectionConfig;
use crate::dsl::QueryDsl;
use crate::engine::{attach_mysql_readonly, ensure_mysql_loaded, execute_prepared, open_engine};
use crate::error::{ErrorCode, QueryError};
use crate::model::QueryResult;
use crate::sql_compiler::compile_dsl_sql;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn is_valid_query_id(id: &str) -> bool {
    let len = id.chars().count();
    (1..=64).contains(&len)
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Generate a query ID matching `[A-Za-z0-9_-]{1,64}`.
pub fn generate_query_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("q_{millis}_{}_{}", std::process::id(), seq)
}

/// Validate an optional caller-supplied `query_id` or generate a unique one.
pub fn resolve_query_id(query_id: Option<&str>) -> Result<String, QueryError> {
    match query_id {
        Some(id) => {
            if is_valid_query_id(id) {
                Ok(id.to_string())
            } else {
                Err(QueryError::new(
                    ErrorCode::InvalidArgument,
                    "query_id must be 1..=64 characters from [A-Za-z0-9_-]",
                ))
            }
        }
        None => Ok(generate_query_id()),
    }
}

/// Execute a read-only MySQL basic query through DuckDB's `mysql` extension.
///
/// Order of operations: validate `query_id` and config/DSL, compile parameterized SQL,
/// open in-memory DuckDB with resource limits, load `mysql` extension, attach via a temporary
/// Secret in `READ_ONLY` mode, run prepared query and collect JSON rows.
pub fn execute_query(
    dsl: &QueryDsl,
    cfg: &MySqlConnectionConfig,
    query_id: Option<&str>,
) -> Result<QueryResult, QueryError> {
    let qid = resolve_query_id(query_id)?;
    cfg.validate()?;
    dsl.validate()?;
    let compiled = compile_dsl_sql(dsl, &["ai_search_db", &dsl.from])?;

    let start = Instant::now();
    let conn = open_engine(cfg)?;
    ensure_mysql_loaded(&conn, cfg.mysql_extension_path.as_deref())?;
    attach_mysql_readonly(&conn, cfg)?;
    let (_cols, rows) = execute_prepared(&conn, &compiled, &cfg.password)?;
    let row_count = rows.len() as u64;

    tracing::info!(
        query_id = %qid,
        table = %dsl.from,
        row_count = row_count,
        elapsed_ms = start.elapsed().as_millis() as u64,
        "query executed"
    );

    Ok(QueryResult {
        schema_version: "1.0".to_string(),
        query_id: qid,
        source_table: dsl.from.clone(),
        row_count,
        rows,
        executed_sql: compiled.sql,
    })
}
