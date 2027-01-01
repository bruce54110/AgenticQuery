use thiserror::Error;

#[derive(Debug, Error)]
pub enum DataSourceError {
    #[error("DuckDB error: {0}")]
    Duckdb(#[from] duckdb::Error),
    #[error("failed to create connection pool: {0}")]
    Pool(#[from] r2d2::Error),
}

/// 数据源查询阶段的领域错误：持有外部库原始错误并保留 `#[source]` 错误链，脱敏与错误码映射在对外边界完成。
#[derive(Debug, Error)]
pub enum SourceQueryError {
    #[error("connection pool error: {0}")]
    Pool(#[from] r2d2::Error),
    #[error("query execution failed: {0}")]
    Execution(#[from] duckdb::Error),
}
