//! DuckDB MySQL extension pool initialization and read-only catalog attach.

use duckdb::{Connection, DuckdbConnectionManager};
use r2d2::Pool;

use crate::config::MySqlConnectionConfig;
use crate::datasource::{connection, error::DataSourceError};

pub(crate) const SECRET_NAME: &str = "search_mysql";
pub(crate) const CATALOG_ALIAS: &str = "mysql_db";

fn sql_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(crate) fn build_secret_sql(cfg: &MySqlConnectionConfig) -> String {
    format!(
        "CREATE OR REPLACE TEMPORARY SECRET {SECRET_NAME} (TYPE mysql, HOST {}, PORT {}, DATABASE {}, USER {}, PASSWORD {})",
        sql_string_literal(&cfg.host),
        cfg.port,
        sql_string_literal(&cfg.database),
        sql_string_literal(&cfg.user),
        sql_string_literal(&cfg.password),
    )
}

fn load_mysql_extension(
    conn: &Connection,
    cfg: &MySqlConnectionConfig,
) -> Result<(), duckdb::Error> {
    if let Some(path) = &cfg.mysql_extension_path {
        let sql = format!("LOAD '{}';", path.replace('\'', "''"));
        if conn.execute_batch(&sql).is_ok() {
            return Ok(());
        }
    }
    if conn.execute_batch("LOAD mysql;").is_ok() {
        return Ok(());
    }
    conn.execute_batch("INSTALL mysql; LOAD mysql;")
}

pub(crate) fn build_mysql_extension(
    conn: &Connection,
    cfg: &MySqlConnectionConfig,
) -> Result<(), DataSourceError> {
    load_mysql_extension(conn, cfg)?;
    conn.execute_batch(&build_secret_sql(cfg))?;
    Ok(())
}

pub(crate) fn build_mysql_attach_sql() -> String {
    format!("ATTACH DATABASE '' AS {CATALOG_ALIAS} (TYPE mysql, SECRET {SECRET_NAME}, READ_ONLY)")
}

pub(crate) fn attach_mysql(conn: &Connection) -> Result<(), DataSourceError> {
    conn.execute_batch(&build_mysql_attach_sql())?;
    Ok(())
}

pub(crate) fn build_mysql_pool(
    cfg: &MySqlConnectionConfig,
) -> Result<Pool<DuckdbConnectionManager>, DataSourceError> {
    let mem: String = cfg
        .memory_limit
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();
    let pool = connection::build_duckdb_pool()?;
    let conn = pool.get()?;
    conn.execute_batch(&format!(
        "SET memory_limit = '{mem}'; SET threads = {};",
        cfg.threads
    ))?;
    build_mysql_extension(&conn, cfg)?;
    attach_mysql(&conn)?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_sql_quotes_string_values() {
        let cfg = MySqlConnectionConfig::new("127.0.0.1", 3306, "root", "mydb", "s3cret");
        assert_eq!(
            build_secret_sql(&cfg),
            "CREATE OR REPLACE TEMPORARY SECRET search_mysql (TYPE mysql, HOST '127.0.0.1', PORT 3306, DATABASE 'mydb', USER 'root', PASSWORD 's3cret')"
        );
    }

    #[test]
    fn secret_sql_escapes_single_quotes_in_password_and_user() {
        let cfg = MySqlConnectionConfig::new("localhost", 3307, "o'brien", "db'name", "p'ass'word");
        assert_eq!(
            build_secret_sql(&cfg),
            "CREATE OR REPLACE TEMPORARY SECRET search_mysql (TYPE mysql, HOST 'localhost', PORT 3307, DATABASE 'db''name', USER 'o''brien', PASSWORD 'p''ass''word')"
        );
    }

    #[test]
    fn attach_sql_uses_secret_and_read_only_catalog() {
        assert_eq!(
            build_mysql_attach_sql(),
            "ATTACH DATABASE '' AS mysql_db (TYPE mysql, SECRET search_mysql, READ_ONLY)"
        );
    }

    #[test]
    fn pool_has_capacity_one_for_temp_secret_reuse() {
        let pool = connection::build_duckdb_pool().expect("pool");
        assert_eq!(pool.max_size(), 1);
    }
}
