use std::collections::BTreeMap;

use duckdb::types::ValueRef;
use duckdb::{Connection, params_from_iter};
use serde_json::Value;

use crate::config::{MySqlConnectionConfig, normalize_memory_limit};
use crate::error::{ErrorCode, QueryError, looks_networkish, redact_secret};
use crate::model::CompiledQuery;

const CATALOG_ALIAS: &str = "ai_search_db";

pub(crate) type QueryRows = Vec<BTreeMap<String, Value>>;
pub(crate) type PreparedResult = (Vec<String>, QueryRows);

pub(crate) fn open_engine(cfg: &MySqlConnectionConfig) -> Result<Connection, QueryError> {
    let conn = Connection::open_in_memory().map_err(|e| {
        QueryError::redacted(
            ErrorCode::QueryExecutionFailed,
            &e.to_string(),
            &cfg.password,
        )
    })?;
    let mem = normalize_memory_limit(&cfg.memory_limit)?;
    let sql = format!("SET memory_limit = '{mem}'; SET threads = {};", cfg.threads);
    map_engine_result(conn.execute_batch(&sql), &cfg.password)?;
    Ok(conn)
}

pub(crate) fn ensure_mysql_loaded(
    conn: &Connection,
    extension_path: Option<&str>,
) -> Result<(), QueryError> {
    let mut details: Vec<String> = Vec::new();
    if let Some(path) = extension_path {
        let sql = format!("LOAD '{}';", path.replace('\'', "''"));
        match conn.execute_batch(&sql) {
            Ok(()) => return Ok(()),
            Err(e) => details.push(e.to_string()),
        }
    }
    match conn.execute_batch("LOAD mysql;") {
        Ok(()) => return Ok(()),
        Err(e) => details.push(e.to_string()),
    }
    match conn.execute_batch("INSTALL mysql; LOAD mysql;") {
        Ok(()) => Ok(()),
        Err(e) => {
            details.push(e.to_string());
            let raw = details.join("; ");
            let lower = raw.to_lowercase();
            let retryable = looks_networkish(&lower);
            Err(QueryError::with_retryable(
                ErrorCode::MysqlExtensionUnavailable,
                format!("failed to load DuckDB mysql extension: {raw}"),
                retryable,
            ))
        }
    }
}

fn sql_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(crate) fn attach_mysql_readonly(
    conn: &Connection,
    cfg: &MySqlConnectionConfig,
) -> Result<(), QueryError> {
    let secret_sql = format!(
        "CREATE OR REPLACE TEMPORARY SECRET ai_search_mysql (TYPE mysql, HOST {}, PORT {}, DATABASE {}, USER {}, PASSWORD {})",
        sql_string_literal(&cfg.host),
        cfg.port,
        sql_string_literal(&cfg.database),
        sql_string_literal(&cfg.user),
        sql_string_literal(&cfg.password),
    );
    map_engine_result(conn.execute_batch(&secret_sql), &cfg.password)?;
    let attach_sql =
        format!("ATTACH '' AS {CATALOG_ALIAS} (TYPE mysql, SECRET ai_search_mysql, READ_ONLY)");
    map_engine_result(conn.execute_batch(&attach_sql), &cfg.password)?;
    Ok(())
}

pub(crate) fn execute_prepared(
    conn: &Connection,
    compiled: &CompiledQuery,
    password: &str,
) -> Result<PreparedResult, QueryError> {
    execute_prepared_inner(conn, compiled).map_err(|e| {
        QueryError::new(
            ErrorCode::QueryExecutionFailed,
            redact_secret(&e.to_string(), password),
        )
    })
}

fn execute_prepared_inner(
    conn: &Connection,
    compiled: &CompiledQuery,
) -> duckdb::Result<PreparedResult> {
    let mut stmt = conn.prepare(&compiled.sql)?;
    let rows = stmt.query(params_from_iter(compiled.params.iter()))?;
    let stmt_ref = rows.as_ref().expect("statement reference is kept by Rows");
    let col_count = stmt_ref.column_count();
    let mut col_names = Vec::with_capacity(col_count);
    for i in 0..col_count {
        col_names.push(
            stmt_ref
                .column_name(i)
                .map(|s| s.to_string())
                .unwrap_or_else(|_| format!("col_{i}")),
        );
    }
    let mut rows = rows;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut map = BTreeMap::new();
        for (i, name) in col_names.iter().enumerate() {
            map.insert(name.clone(), value_ref_to_json(row.get_ref(i)?));
        }
        out.push(map);
    }
    Ok((col_names, out))
}

pub(crate) fn classify_engine_error(raw: &str, password: &str) -> QueryError {
    let lower = raw.to_lowercase();
    let cleaned = redact_secret(raw, password);
    let (code, retryable) = if lower.contains("access denied")
        || lower.contains("1045")
        || lower.contains("authentication failed")
    {
        (ErrorCode::MysqlAuthFailed, false)
    } else if lower.contains("command denied")
        || lower.contains("1142")
        || lower.contains("permission denied")
        || lower.contains("privilege")
    {
        (ErrorCode::MysqlPermissionDenied, false)
    } else if lower.contains("doesn't exist")
        || lower.contains("unknown table")
        || lower.contains("1146")
        || (lower.contains("table") && lower.contains("not found"))
    {
        (ErrorCode::TableNotFound, false)
    } else if lower.contains("extension")
        && (lower.contains("could not be loaded")
            || lower.contains("failed to load")
            || lower.contains("failed to download")
            || lower.contains("install")
            || lower.contains("load"))
    {
        (
            ErrorCode::MysqlExtensionUnavailable,
            looks_networkish(&lower),
        )
    } else if lower.contains("can't connect")
        || lower.contains("cannot connect")
        || lower.contains("could not connect")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("lost connection")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("2003")
        || lower.contains("2006")
        || lower.contains("2013")
    {
        (ErrorCode::MysqlConnectionFailed, true)
    } else {
        let retryable = lower.contains("interrupt") || lower.contains("timed out");
        (ErrorCode::QueryExecutionFailed, retryable)
    };
    QueryError::with_retryable(code, cleaned, retryable)
}

pub(crate) fn map_engine_result<T>(
    res: duckdb::Result<T>,
    password: &str,
) -> Result<T, QueryError> {
    match res {
        Ok(v) => Ok(v),
        Err(e) => Err(classify_engine_error(&e.to_string(), password)),
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub(crate) fn value_ref_to_json(v: ValueRef<'_>) -> Value {
    use serde_json::json;
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => json!(b),
        ValueRef::TinyInt(n) => json!(n),
        ValueRef::SmallInt(n) => json!(n),
        ValueRef::Int(n) => json!(n),
        ValueRef::BigInt(n) => json!(n),
        ValueRef::UTinyInt(n) => json!(n),
        ValueRef::USmallInt(n) => json!(n),
        ValueRef::UInt(n) => json!(n),
        ValueRef::UBigInt(n) => json!(n),
        ValueRef::HugeInt(n) => {
            if let Ok(v) = i64::try_from(n) {
                json!(v)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::UHugeInt(n) => {
            if let Ok(v) = u64::try_from(n) {
                json!(v)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Float(n) => {
            if n.is_finite() {
                json!(n as f64)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Double(n) => {
            if n.is_finite() {
                json!(n)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Decimal(d) => json!(d.to_string()),
        ValueRef::Text(bytes) => json!(String::from_utf8_lossy(bytes)),
        ValueRef::Blob(bytes) | ValueRef::Geometry(bytes) => {
            json!(format!("0x{}", hex_encode(bytes)))
        }
        ValueRef::Date32(days) => {
            let (y, m, d) = civil_from_days(i64::from(days));
            json!(format!("{y:04}-{m:02}-{d:02}"))
        }
        ValueRef::Timestamp(unit, val) => {
            let micros = unit.to_micros(val);
            let secs = micros.div_euclid(1_000_000);
            let frac = micros.rem_euclid(1_000_000);
            let days = secs.div_euclid(86_400);
            let sod = secs.rem_euclid(86_400);
            let (y, mo, da) = civil_from_days(days);
            let hh = sod / 3600;
            let mm = (sod % 3600) / 60;
            let ss = sod % 60;
            if frac == 0 {
                json!(format!("{y:04}-{mo:02}-{da:02}T{hh:02}:{mm:02}:{ss:02}Z"))
            } else {
                json!(format!(
                    "{y:04}-{mo:02}-{da:02}T{hh:02}:{mm:02}:{ss:02}.{frac:06}Z"
                ))
            }
        }
        ValueRef::Time64(unit, val) => json!(format!("{} micros", unit.to_micros(val))),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => json!(format!("{months}m {days}d {nanos}ns")),
        other => json!(format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn execute_prepared_failure_keeps_duckdb_message_and_query_failed_code() {
        let dsl =
            crate::dsl::parse_query_dsl(r#"{"from":"articles_missing_xyz","limit":5}"#).unwrap();
        let compiled =
            crate::sql_compiler::compile_dsl_sql(&dsl, &["articles_missing_xyz"]).unwrap();
        let conn = Connection::open_in_memory().unwrap();
        let err = execute_prepared(&conn, &compiled, "").expect_err("missing table must fail");
        assert_eq!(err.code, ErrorCode::QueryExecutionFailed);
        assert!(!err.retryable);

        let conn2 = Connection::open_in_memory().unwrap();
        let raw_msg = conn2
            .prepare(&compiled.sql)
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert_eq!(
            err.message, raw_msg,
            "message must equal duckdb::Error message verbatim"
        );
    }

    #[test]
    fn engine_error_classification_and_redaction() {
        let pwd = "Secret!pw99";
        let cases = [
            (
                "IO Error: Extension \"mysql\" could not be loaded",
                ErrorCode::MysqlExtensionUnavailable,
            ),
            (
                "MySQL error 1045: Access denied for user 'u'@'host' (using password: Secret!pw99)",
                ErrorCode::MysqlAuthFailed,
            ),
            (
                "ERROR 1142 (42000): SELECT command denied to user 'u' for table 't'",
                ErrorCode::MysqlPermissionDenied,
            ),
            (
                "ERROR 1146 (42S02): Table 'db.nope' doesn't exist",
                ErrorCode::TableNotFound,
            ),
            (
                "MySQL connection error: Can't connect to MySQL server on '127.0.0.1' (Connection refused)",
                ErrorCode::MysqlConnectionFailed,
            ),
            (
                "Lost connection to MySQL server during query (timed out)",
                ErrorCode::MysqlConnectionFailed,
            ),
            (
                "Parser Error: syntax error at or near FOO",
                ErrorCode::QueryExecutionFailed,
            ),
        ];
        for (raw, expected) in cases {
            let e = classify_engine_error(raw, pwd);
            assert_eq!(e.code, expected, "raw: {raw}, got {:?}", e);
            assert!(!e.message.contains(pwd), "password leaked: {}", e.message);
        }
        assert!(classify_engine_error("Can't connect due to timed out", pwd).retryable);
        assert!(!classify_engine_error("Access denied (1045)", pwd).retryable);
        assert!(!classify_engine_error("Table 'x' doesn't exist", pwd).retryable);
    }

    #[test]
    fn value_ref_to_json_real_duckdb_literals() {
        let conn = Connection::open_in_memory().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT CAST(12.50 AS DECIMAL(10,2)), DATE '2026-01-15', TIMESTAMP '2026-01-15 08:30:45', CAST('ab' AS BLOB), NULL, true, 42, CAST(1.5 AS DOUBLE)",
            )
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let row = rows.next().unwrap().unwrap();
        let vals: Vec<Value> = (0..8)
            .map(|i| value_ref_to_json(row.get_ref(i).unwrap()))
            .collect();
        assert_eq!(vals[0], json!("12.50"));
        assert_eq!(vals[1], json!("2026-01-15"));
        assert_eq!(vals[2], json!("2026-01-15T08:30:45Z"));
        assert_eq!(vals[3], json!("0x6162"));
        assert_eq!(vals[4], Value::Null);
        assert_eq!(vals[5], json!(true));
        assert_eq!(vals[6], json!(42));
        assert_eq!(vals[7], json!(1.5));
    }
}
