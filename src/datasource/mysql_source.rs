/// DuckDB MySQL extensions

use duckdb::{Connection, Error};

use crate::datasource::{connection, error::DataSourceError};
use r2d2::Pool;
use duckdb::DuckdbConnectionManager;

pub(crate) const SECRET_NAME: &str = "search_mysql";


pub struct MySqlConnectionConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub password: String,
}

pub(crate) fn bulid_secret_sql(cfg: &MySqlConnectionConfig) -> String {
    format!(
        "CREATE OR REPLACE SECRET {SECRET_NAME}
        (TYPE mysql, HOST {}, PORT {}, DATABASE {}, USER {}, PASSWORD {})",
         &cfg.host,
        &cfg.port,
        &cfg.database,
        &cfg.user,
        &cfg.password
       
    )
}    

/// 加载MySQL 扩展
pub(crate) fn build_mysql_extension(conn: &Connection, cfg:&MySqlConnectionConfig) -> Result<(), DataSourceError> {
    conn.execute_batch("INSTALL mysql;
                             LOAD mysql;
    ")?;
    conn.execute_batch(&bulid_secret_sql(cfg))?;
    Ok(())
}


/// 加载MySQL 连接池
pub fn build_mysql_pool(cfg: &MySqlConnectionConfig) -> Result<Pool<DuckdbConnectionManager>, DataSourceError> {
    let pool = connection::build_duckdb_pool()?;
    let conn = pool.get()?;
    build_mysql_extension(&conn, cfg);
    Ok(pool)
}