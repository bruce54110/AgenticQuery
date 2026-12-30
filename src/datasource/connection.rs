use r2d2::Pool;

/// DuckDB Connection

/// 连接池
pub struct DuckdbConnectionPool {

}

impl DuckdbConnectionPool {
    fn new() -> Pool<> {
        DuckdbConnectionManager::file("dddd.db");
        todo!()
    }
    
}