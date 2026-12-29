use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

#[derive(Debug, Clone, PartialEq)]
/// Parameter value bound to a SQL `?` placeholder via the DuckDB C API.
pub enum BoundValue {
    Text(String),
    Int(i64),
    UInt(u64),
    Float(f64),
}

impl duckdb::types::ToSql for BoundValue {
    fn to_sql(&self) -> duckdb::Result<duckdb::types::ToSqlOutput<'_>> {
        match self {
            BoundValue::Text(s) => s.to_sql(),
            BoundValue::Int(v) => v.to_sql(),
            BoundValue::UInt(v) => v.to_sql(),
            BoundValue::Float(v) => v.to_sql(),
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
