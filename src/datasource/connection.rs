use duckdb::DuckdbConnectionManager;
use r2d2::Pool;
use crate::datasource::error::DataSourceError;


/// DuckDB Connection

pub fn build_duckdb_pool() -> Result<Pool<DuckdbConnectionManager>, DataSourceError> {
        let manager = DuckdbConnectionManager::memory()?;
        let pool = Pool::new(manager)?;
        Ok(pool)
    }

