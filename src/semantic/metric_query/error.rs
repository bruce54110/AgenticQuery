use std::error::Error;
use std::fmt;

use serde_json::{Value, json};

/// 指标查询编译与执行领域的稳定错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricQueryErrorCode {
    /// 请求参数结构、未知键、值类型或值域不符合契约。
    InvalidQuery,
    /// 请求的指标、维度或过滤字段未在当前主事实数据集声明。
    NameNotFound,
    /// 引用了当前数据集中 `exposed=false` 的未开放字段。
    FieldNotExposed,
    /// 前置校验通过后底层 DuckDB 执行查询失败。
    QueryExecutionFailed,
}

impl MetricQueryErrorCode {
    /// 返回稳定的字符串错误码。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidQuery => "E_INVALID_QUERY",
            Self::NameNotFound => "E_NAME_NOT_FOUND",
            Self::FieldNotExposed => "FIELD_NOT_EXPOSED",
            Self::QueryExecutionFailed => "QUERY_EXECUTION_FAILED",
        }
    }
}

/// 指标查询编译与执行领域的结构化错误（保留底层 DuckDB 错误链）。
#[derive(Debug)]
pub struct MetricQueryError {
    code: MetricQueryErrorCode,
    message: String,
    path: Option<String>,
    details: Value,
    source: Option<Box<duckdb::Error>>,
}

impl MetricQueryError {
    /// 通用构造器：组装错误码、说明、可选路径、详情与底层 DuckDB 源错误。
    pub(crate) fn new(
        code: MetricQueryErrorCode,
        message: impl Into<String>,
        path: Option<String>,
        details: Value,
        source: Option<duckdb::Error>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            path,
            details,
            source: source.map(Box::new),
        }
    }

    /// 构造参数契约/结构/值域校验失败（E_INVALID_QUERY）错误。
    pub(crate) fn invalid_query(
        path: Option<String>,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self::new(
            MetricQueryErrorCode::InvalidQuery,
            message,
            path,
            details,
            None,
        )
    }

    /// 构造名称未在当前主事实数据集声明（E_NAME_NOT_FOUND）错误。
    pub(crate) fn name_not_found(
        path: Option<String>,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self::new(
            MetricQueryErrorCode::NameNotFound,
            message,
            path,
            details,
            None,
        )
    }

    /// 构造未开放字段引用（FIELD_NOT_EXPOSED）错误；只记录逻辑字段名，绝不写入物理列或表达式。
    pub(crate) fn field_not_exposed(path: Option<String>, field_name: &str) -> Self {
        Self::new(
            MetricQueryErrorCode::FieldNotExposed,
            format!("field '{field_name}' is not exposed for grouping or filtering"),
            path,
            json!({ "field": field_name }),
            None,
        )
    }

    /// 构造执行阶段失败错误（QUERY_EXECUTION_FAILED），并把原始 duckdb::Error 收进 Box 以保留 source() 链。
    pub(crate) fn query_execution_failed(
        message: impl Into<String>,
        duckdb_err: duckdb::Error,
    ) -> Self {
        Self::new(
            MetricQueryErrorCode::QueryExecutionFailed,
            message,
            None,
            json!({}),
            Some(duckdb_err),
        )
    }

    /// 返回稳定错误码枚举。
    pub fn code(&self) -> MetricQueryErrorCode {
        self.code
    }

    /// 返回稳定字符串错误码。
    pub const fn code_str(&self) -> &'static str {
        self.code.as_str()
    }

    /// 返回人类可读的错误原因。
    pub fn message(&self) -> &str {
        &self.message
    }

    /// 返回出错的请求参数路径（如有）。
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// 返回结构化错误详情。
    pub fn details(&self) -> &Value {
        &self.details
    }

    /// 返回错误是否可重试；客户端参数与权限错误恒为 `false`。
    pub const fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for MetricQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(p) => write!(f, "[{}] {}: {}", self.code_str(), p, self.message),
            None => write!(f, "[{}] {}", self.code_str(), self.message),
        }
    }
}

impl Error for MetricQueryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref().map(|e| e as &(dyn Error + 'static))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_display_and_retryable_are_stable() {
        assert_eq!(
            MetricQueryErrorCode::InvalidQuery.as_str(),
            "E_INVALID_QUERY"
        );
        assert_eq!(
            MetricQueryErrorCode::NameNotFound.as_str(),
            "E_NAME_NOT_FOUND"
        );
        assert_eq!(
            MetricQueryErrorCode::FieldNotExposed.as_str(),
            "FIELD_NOT_EXPOSED"
        );
        assert_eq!(
            MetricQueryErrorCode::QueryExecutionFailed.as_str(),
            "QUERY_EXECUTION_FAILED"
        );

        let e1 = MetricQueryError::invalid_query(
            Some("limit".to_string()),
            "limit must be >= 1",
            json!({}),
        );
        assert_eq!(
            e1.to_string(),
            "[E_INVALID_QUERY] limit: limit must be >= 1"
        );
        assert!(!e1.retryable());
        assert_eq!(e1.path(), Some("limit"));
        assert_eq!(e1.code(), MetricQueryErrorCode::InvalidQuery);
        assert_eq!(e1.message(), "limit must be >= 1");
        assert_eq!(e1.details(), &json!({}));
        assert!(Error::source(&e1).is_none());

        let e2 = MetricQueryError::name_not_found(None, "missing", json!({}));
        assert_eq!(e2.to_string(), "[E_NAME_NOT_FOUND] missing");
        assert!(Error::source(&e2).is_none());
    }

    #[test]
    fn execution_error_preserves_duckdb_source_chain() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let raw = conn
            .prepare("SELECT * FROM table_that_does_not_exist_999")
            .expect_err("prepare must fail on missing table");
        let err = MetricQueryError::query_execution_failed("metric query failed", raw);
        assert_eq!(err.code_str(), "QUERY_EXECUTION_FAILED");
        let src = Error::source(&err).expect("source present");
        let downcast = src
            .downcast_ref::<duckdb::Error>()
            .expect("source downcasts to duckdb::Error");
        assert!(
            downcast
                .to_string()
                .contains("table_that_does_not_exist_999")
        );
        assert!(!err.retryable());
    }

    #[test]
    fn field_not_exposed_details_only_contains_logical_field() {
        let err = MetricQueryError::field_not_exposed(Some("filters[0].field".into()), "is_test");
        assert_eq!(err.code_str(), "FIELD_NOT_EXPOSED");
        assert!(!err.to_string().contains("secret_col"));
        assert!(!err.details().to_string().contains("secret_col"));
        assert_eq!(err.details(), &json!({ "field": "is_test" }));
    }
}
