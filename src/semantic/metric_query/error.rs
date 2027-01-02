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
    /// 时间窗结构、日期格式或起止先后顺序非法。
    TimeRangeInvalid,
    /// 模型 `require_time_range` 要求时间窗但请求未提供。
    TimeRangeRequired,
    /// 自然日跨度超过 `trust.max_time_span_days` 上限。
    TimeRangeExceedsLimit,
    /// 指标默认时间字段冲突或部分缺失导致口径不明确。
    TimeFieldAmbiguous,
    /// 未显式指定时间字段且全部默认回退候选均无可用值。
    TimeFieldRequired,
    /// 请求的维表没有从主事实出发的一跳正向关联边。
    NoPath,
    /// 主事实到同一维表存在两条及以上正向关联边导致路径歧义。
    AmbiguousPath,
    /// 关联方向、类型或关联键列定义不受支持。
    UnsupportedRelation,
    /// 模型行权限配置在当前数据集位置或关联形态下暂不支持执行。
    PolicyUnsupported,
}

impl MetricQueryErrorCode {
    /// 返回稳定的字符串错误码。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidQuery => "E_INVALID_QUERY",
            Self::NameNotFound => "E_NAME_NOT_FOUND",
            Self::FieldNotExposed => "FIELD_NOT_EXPOSED",
            Self::QueryExecutionFailed => "QUERY_EXECUTION_FAILED",
            Self::TimeRangeInvalid => "TIME_RANGE_INVALID",
            Self::TimeRangeRequired => "TIME_RANGE_REQUIRED",
            Self::TimeRangeExceedsLimit => "TIME_RANGE_EXCEEDS_LIMIT",
            Self::TimeFieldAmbiguous => "TIME_FIELD_AMBIGUOUS",
            Self::TimeFieldRequired => "TIME_FIELD_REQUIRED",
            Self::NoPath => "E_NO_PATH",
            Self::AmbiguousPath => "AMBIGUOUS_PATH",
            Self::UnsupportedRelation => "UNSUPPORTED_RELATION",
            Self::PolicyUnsupported => "POLICY_UNSUPPORTED",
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

    /// 构造时间窗格式/结构非法错误（TIME_RANGE_INVALID）。
    pub(crate) fn time_invalid(
        path: Option<String>,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self::new(
            MetricQueryErrorCode::TimeRangeInvalid,
            message,
            path,
            details,
            None,
        )
    }

    /// 构造必填时间窗缺失错误（TIME_RANGE_REQUIRED）。
    pub(crate) fn time_required(
        path: Option<String>,
        message: impl Into<String>,
        details: Value,
    ) -> Self {
        Self::new(
            MetricQueryErrorCode::TimeRangeRequired,
            message,
            path,
            details,
            None,
        )
    }

    /// 构造时间跨度超限错误（TIME_RANGE_EXCEEDS_LIMIT），固定记录实际天数与配置上限。
    pub(crate) fn time_span_exceeded(span_days: i64, max_days: i64) -> Self {
        Self::new(
            MetricQueryErrorCode::TimeRangeExceedsLimit,
            "time range span exceeds configured maximum days",
            Some("time_range".to_string()),
            json!({"span_days": span_days, "max_time_span_days": max_days}),
            None,
        )
    }

    /// 构造指标默认时间口径冲突或部分缺失错误（TIME_FIELD_AMBIGUOUS）。
    pub(crate) fn time_field_ambiguous(details: Value) -> Self {
        Self::new(
            MetricQueryErrorCode::TimeFieldAmbiguous,
            "metrics default time fields are conflicting or partially missing; specify time_field",
            Some("time_field".to_string()),
            details,
            None,
        )
    }

    /// 构造无任何可用默认时间字段错误（TIME_FIELD_REQUIRED）。
    pub(crate) fn time_field_required(details: Value) -> Self {
        Self::new(
            MetricQueryErrorCode::TimeFieldRequired,
            "no default time field available; specify time_field explicitly",
            Some("time_range".to_string()),
            details,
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

    /// 构造主事实到维表缺少一跳正向关联边的错误（E_NO_PATH，固定 path 与 details.reason）。
    pub(crate) fn no_path(dataset_name: &str) -> Self {
        Self::new(
            MetricQueryErrorCode::NoPath,
            format!("no direct join relationship declared to dimension '{dataset_name}'"),
            Some("relationships".to_string()),
            json!({"dataset": dataset_name, "reason": "no_direct_relation"}),
            None,
        )
    }

    /// 构造主事实到同一维表存在多条正向边的歧义错误（AMBIGUOUS_PATH）。
    pub(crate) fn ambiguous_path(dataset_name: &str) -> Self {
        Self::new(
            MetricQueryErrorCode::AmbiguousPath,
            format!("multiple join paths to dimension '{dataset_name}', ask admin to resolve"),
            Some("relationships".to_string()),
            json!({"dataset": dataset_name, "reason": "multiple_paths"}),
            None,
        )
    }

    /// 构造方向或关联键列不受支持的关系错误（UNSUPPORTED_RELATION），`reason` 使用固定原因码常量。
    pub(crate) fn unsupported_relation(dataset_name: &str, reason: &str) -> Self {
        Self::new(
            MetricQueryErrorCode::UnsupportedRelation,
            format!("unsupported join relation on dimension '{dataset_name}' ({reason})"),
            Some("relationships".to_string()),
            json!({"dataset": dataset_name, "reason": reason}),
            None,
        )
    }

    /// 构造本次关联维表配置了非空行权限而当前阶段不支持的错误（POLICY_UNSUPPORTED）。
    pub(crate) fn policy_on_dimension_unsupported(dataset_name: &str) -> Self {
        Self::new(
            MetricQueryErrorCode::PolicyUnsupported,
            "row policy on joined dimension table is not supported in stage 04",
            Some("policy.dataset_filters".to_string()),
            json!({"reason": "policy_on_dimension_unsupported", "dataset": dataset_name}),
            None,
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
    fn stage04_path_relation_constructors_contract() {
        let p = MetricQueryError::no_path("products");
        assert_eq!(p.code_str(), "E_NO_PATH");
        assert_eq!(p.path(), Some("relationships"));
        assert_eq!(
            p.details(),
            &json!({"dataset": "products", "reason": "no_direct_relation"})
        );
        let a = MetricQueryError::ambiguous_path("products");
        assert_eq!(a.code_str(), "AMBIGUOUS_PATH");
        assert_eq!(a.details()["reason"], json!("multiple_paths"));
        let u = MetricQueryError::unsupported_relation("products", "invalid_join_columns");
        assert_eq!(u.code_str(), "UNSUPPORTED_RELATION");
        assert_eq!(u.path(), Some("relationships"));
        assert_eq!(u.details()["reason"], json!("invalid_join_columns"));
        assert!(!p.retryable() && !a.retryable() && !u.retryable());
    }

    #[test]
    fn stage04_policy_on_dim_constructor_contract() {
        let err = MetricQueryError::policy_on_dimension_unsupported("products");
        assert_eq!(err.code_str(), "POLICY_UNSUPPORTED");
        assert_eq!(err.path(), Some("policy.dataset_filters"));
        assert_eq!(
            err.details(),
            &json!({"reason": "policy_on_dimension_unsupported", "dataset": "products"})
        );
        assert!(!err.retryable());
    }

    #[test]
    fn stage04_join_error_codes_as_str_match_contract() {
        assert_eq!(MetricQueryErrorCode::NoPath.as_str(), "E_NO_PATH");
        assert_eq!(
            MetricQueryErrorCode::AmbiguousPath.as_str(),
            "AMBIGUOUS_PATH"
        );
        assert_eq!(
            MetricQueryErrorCode::UnsupportedRelation.as_str(),
            "UNSUPPORTED_RELATION"
        );
        assert_eq!(
            MetricQueryErrorCode::PolicyUnsupported.as_str(),
            "POLICY_UNSUPPORTED"
        );
    }

    #[test]
    fn stage03_time_error_codes_and_constructors_match_contract() {
        assert_eq!(
            MetricQueryErrorCode::TimeRangeInvalid.as_str(),
            "TIME_RANGE_INVALID"
        );
        assert_eq!(
            MetricQueryErrorCode::TimeRangeRequired.as_str(),
            "TIME_RANGE_REQUIRED"
        );
        assert_eq!(
            MetricQueryErrorCode::TimeRangeExceedsLimit.as_str(),
            "TIME_RANGE_EXCEEDS_LIMIT"
        );
        assert_eq!(
            MetricQueryErrorCode::TimeFieldAmbiguous.as_str(),
            "TIME_FIELD_AMBIGUOUS"
        );
        assert_eq!(
            MetricQueryErrorCode::TimeFieldRequired.as_str(),
            "TIME_FIELD_REQUIRED"
        );

        let e1 = MetricQueryError::time_invalid(
            Some("time_range.start".into()),
            "bad date",
            json!({"reason": "invalid_date_format"}),
        );
        assert_eq!(e1.code_str(), "TIME_RANGE_INVALID");
        assert_eq!(e1.path(), Some("time_range.start"));
        let e2 = MetricQueryError::time_required(Some("time_range".into()), "required", json!({}));
        assert_eq!(e2.code_str(), "TIME_RANGE_REQUIRED");
        assert_eq!(e2.path(), Some("time_range"));
        let e3 = MetricQueryError::time_span_exceeded(91, 90);
        assert_eq!(e3.code_str(), "TIME_RANGE_EXCEEDS_LIMIT");
        assert_eq!(
            e3.details(),
            &json!({"span_days": 91, "max_time_span_days": 90})
        );
        let e4 = MetricQueryError::time_field_ambiguous(json!({}));
        assert_eq!(e4.code_str(), "TIME_FIELD_AMBIGUOUS");
        assert_eq!(e4.path(), Some("time_field"));
        let e5 = MetricQueryError::time_field_required(json!({}));
        assert_eq!(e5.code_str(), "TIME_FIELD_REQUIRED");
        assert_eq!(e5.path(), Some("time_range"));
        for e in [&e1, &e2, &e3, &e4, &e5] {
            assert!(!e.retryable());
        }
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
