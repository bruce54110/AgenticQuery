use thiserror::Error;


#[derive(Debug, Error)]
pub enum DataSourceError {
    #[error("DuckDB error: {0}")]
    Duckdb(#[from] duckdb::Error),
    #[error("failed to create connection pool: {0}")]
    Pool(#[from] r2d2::Error)

}
