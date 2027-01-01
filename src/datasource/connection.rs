use crate::datasource::error::DataSourceError;
use duckdb::DuckdbConnectionManager;
use r2d2::Pool;

/// DuckDB Connection
pub fn build_duckdb_pool() -> Result<Pool<DuckdbConnectionManager>, DataSourceError> {
    let manager = DuckdbConnectionManager::memory()?;
    let pool = Pool::builder().max_size(1).build(manager)?;
    Ok(pool)
}
