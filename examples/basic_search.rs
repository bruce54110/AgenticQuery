use agentic_query::{compile_dsl_sql, parse_query_dsl};
use duckdb::{Connection, params_from_iter};
use std::error::Error;
fn main() -> Result<(), Box<dyn Error>> {
    let sample_json = r#"{
        "from": "articles",
        "match": { "fields": ["title", "body"], "query": "duckdb" },
        "filter": { "field": "status", "op": "in", "value": ["published", "draft"] },
        "sort": [ { "field": "id", "order": "desc" } ],
        "limit": 5
    }"#;

    let dsl = parse_query_dsl(sample_json)?;
    let compiled = compile_dsl_sql(&dsl, &["articles"])?;

    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        r#"
        CREATE TABLE articles (id BIGINT PRIMARY KEY, title VARCHAR, body VARCHAR, status VARCHAR);
        INSERT INTO articles VALUES
            (1, 'DuckDB 搜索入门', '使用 duckdb 内置函数', 'published'),
            (2, 'Rust 与 DuckDB', 'duckdb 参数绑定示例', 'published'),
            (3, 'Cooking notes', 'soup recipe', 'draft'),
            (4, 'DuckDB 进阶', '混合检索架构', 'draft'),
            (5, '随笔', '周末记录', 'published');
        "#,
    )?;

    let mut stmt = conn.prepare(&compiled.sql)?;
    let rows = stmt.query(params_from_iter(compiled.params.iter()))?;
    let stmt_ref = rows.as_ref().expect("statement reference is kept by Rows");
    let col_count = stmt_ref.column_count();
    let mut names = Vec::with_capacity(col_count);
    for i in 0..col_count {
        names.push(
            stmt_ref
                .column_name(i)
                .map(|s| s.to_string())
                .unwrap_or_else(|_| format!("c{i}")),
        );
    }
    let mut rows = rows;
    let mut result_rows = Vec::new();
    while let Some(row) = rows.next()? {
        let mut obj = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let v: serde_json::Value = match row.get_ref(i)? {
                duckdb::types::ValueRef::Int(n) => serde_json::json!(n),
                duckdb::types::ValueRef::BigInt(n) => serde_json::json!(n),
                duckdb::types::ValueRef::Text(b) => {
                    serde_json::Value::String(String::from_utf8_lossy(b).into_owned())
                }
                _ => serde_json::Value::Null,
            };
            obj.insert(name.clone(), v);
        }
        result_rows.push(obj);
    }

    let out = serde_json::json!({
        "dsl": dsl,
        "executed_sql": compiled.sql,
        "params_count": compiled.params.len(),
        "row_count": result_rows.len(),
        "rows": result_rows
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
