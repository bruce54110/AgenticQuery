use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

#[derive(Debug, Clone, PartialEq)]
/// Parameter value bound to a SQL `?` placeholder via the DuckDB C API.
pub enum BoundValue {
    /// 字符串参数值。
    Text(String),
    /// 有符号整数参数值。
    Int(i64),
    /// 无符号整数参数值。
    UInt(u64),
    /// 浮点参数值。
    Float(f64),
    /// 布尔参数值（供布尔列比较或布尔常量绑定使用）。
    Bool(bool),
}

impl duckdb::types::ToSql for BoundValue {
    fn to_sql(&self) -> duckdb::Result<duckdb::types::ToSqlOutput<'_>> {
        match self {
            BoundValue::Text(s) => s.to_sql(),
            BoundValue::Int(v) => v.to_sql(),
            BoundValue::UInt(v) => v.to_sql(),
            BoundValue::Float(v) => v.to_sql(),
            BoundValue::Bool(v) => v.to_sql(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
/// Parameterized SELECT SQL and its ordered placeholder values.
pub struct CompiledQuery {
    pub sql: String,
    pub params: Vec<BoundValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Successful query response serialized to stdout as JSON.
pub struct QueryResult {
    pub schema_version: String,
    pub query_id: String,
    pub source_table: String,
    pub row_count: u64,
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
    pub executed_sql: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Machine-readable error payload (`code`, redacted `message`, `retryable`).
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Top-level JSON error envelope returned on failures.
pub struct ErrorResponse {
    pub schema_version: String,
    pub query_id: String,
    pub error: ErrorBody,
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckdb::params_from_iter;

    #[test]
    fn bound_value_bool_binds_and_existing_variants_work() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let b = [BoundValue::Bool(true)];
        let ok: bool = conn
            .query_row("SELECT ? = true", params_from_iter(b.iter()), |r| r.get(0))
            .unwrap();
        assert!(ok);
        let f = [BoundValue::Bool(false)];
        let not_ok: bool = conn
            .query_row("SELECT ? = true", params_from_iter(f.iter()), |r| r.get(0))
            .unwrap();
        assert!(!not_ok);

        let mixed = [
            BoundValue::Text("paid".to_string()),
            BoundValue::Int(-5),
            BoundValue::UInt(7),
            BoundValue::Float(1.5),
        ];
        let sum: f64 = conn
            .query_row(
                "SELECT length(?) + ? + ? + ?",
                params_from_iter(mixed.iter()),
                |r| r.get(0),
            )
            .unwrap();
        assert!((sum - (4.0 - 5.0 + 7.0 + 1.5)).abs() < 1e-9);
    }
}
