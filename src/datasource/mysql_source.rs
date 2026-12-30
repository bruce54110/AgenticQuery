/// DuckDB MySQL extensions
use std::fmt::format;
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
        "CREATE OR REPLACE TEMPORARY SECRET {SECRET_NAME}
        (TYPE mysql, HOST {}, PORT {}, DATABASE {}, USER {}, PASSWORD {})",
         &cfg.host,
        &cfg.port,
        &cfg.database,
        &cfg.user,
        &cfg.password
       
    )
}    