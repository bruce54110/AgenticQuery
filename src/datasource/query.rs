use std::collections::BTreeMap;

use duckdb::DuckdbConnectionManager;
use duckdb::params_from_iter;
use r2d2::Pool;
use serde_json::Value;

use crate::datasource::error::SourceQueryError;
use crate::engine::value_ref_to_json;
use crate::model::CompiledQuery;

pub(crate) fn execute_compiled_on_pool(
    pool: &Pool<DuckdbConnectionManager>,
    compiled: &CompiledQuery,
) -> Result<Vec<BTreeMap<String, Value>>, SourceQueryError> {
    let conn = pool.get()?;
    Ok(execute_inner(&conn, compiled)?)
}

fn execute_inner(
    conn: &duckdb::Connection,
    compiled: &CompiledQuery,
) -> duckdb::Result<Vec<BTreeMap<String, Value>>> {
    let mut stmt = conn.prepare(&compiled.sql)?;
    let mut rows = stmt.query(params_from_iter(compiled.params.iter()))?;
    let col_count = rows.as_ref().map(|r| r.column_count()).unwrap_or(0);
    let mut col_names = Vec::with_capacity(col_count);
    for i in 0..col_count {
        col_names.push(
            rows.as_ref()
                .and_then(|r| r.column_name(i).ok())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("col_{i}")),
        );
    }
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut map = BTreeMap::new();
        for (i, name) in col_names.iter().enumerate() {
            map.insert(name.clone(), value_ref_to_json(row.get_ref(i)?));
        }
        out.push(map);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile_dsl_sql;
    use crate::dsl::parse_query_dsl;

    #[test]
    fn execute_real_pool_rows_and_missing_table_keeps_duckdb_message() {
        let pool = Pool::builder()
            .max_size(1)
            .build(DuckdbConnectionManager::memory().unwrap())
            .unwrap();
        {
            let conn = pool.get().unwrap();
            conn.execute_batch(
                "CREATE TABLE items (id BIGINT); INSERT INTO items VALUES (7), (8);",
            )
            .unwrap();
        }
        let dsl = parse_query_dsl(r#"{"from":"items","limit":10}"#).unwrap();
        let compiled = compile_dsl_sql(&dsl, &["items"]).unwrap();
        let rows = execute_compiled_on_pool(&pool, &compiled).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], serde_json::json!(7));

        let missing_dsl = parse_query_dsl(r#"{"from":"missing_table","limit":10}"#).unwrap();
        let missing_compiled = compile_dsl_sql(&missing_dsl, &["missing_table"]).unwrap();
        match execute_compiled_on_pool(&pool, &missing_compiled).unwrap_err() {
            err @ SourceQueryError::Execution(_) => {
                let SourceQueryError::Execution(inner) = &err else {
                    unreachable!()
                };
                let raw = inner.to_string();
                assert!(
                    raw.contains("missing_table"),
                    "expected raw duckdb message: {raw}"
                );
                assert!(
                    raw.contains("does not exist"),
                    "expected raw duckdb text: {raw}"
                );
                assert!(std::error::Error::source(&err).is_some());
            }
            other => panic!("expected SourceQueryError::Execution, got {other:?}"),
        }
    }
}
