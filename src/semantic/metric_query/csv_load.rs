use std::collections::BTreeMap;
use std::path::Path;

use duckdb::params_from_iter;

use crate::model::BoundValue;
use crate::semantic::{
    ColumnNamespace, DataType, DatasetDef, Expr, ExpressionKind, parse_expression,
};

use super::compiler::quote_ident;
use super::error::MetricQueryError;

/// 构造 CSV 导入失败错误（统一 `E_INVALID_QUERY` 与 `details.reason` 供 CLI/测试精确匹配）。
fn csv_error(path: Option<String>, reason: &str, message: impl Into<String>) -> MetricQueryError {
    MetricQueryError::invalid_query(path, message, serde_json::json!({"reason": reason}))
}

/// 将字段声明的数据类型映射为 DuckDB 建表类型常量名（只来自 4 个固定类型白名单）。
fn duckdb_type_name(datatype: DataType) -> &'static str {
    match datatype {
        DataType::Timestamp => "TIMESTAMP",
        DataType::Number | DataType::Decimal => "DOUBLE",
        DataType::Boolean => "BOOLEAN",
        DataType::String => "VARCHAR",
    }
}

/// 通过 01 AST 提取字段标量表达式直接映射的物理列名（仅裸物理列或 `source.` 列，复杂表达式不映射单列）。
fn build_physical_type_map(dataset: &DatasetDef) -> BTreeMap<String, DataType> {
    let mut map = BTreeMap::new();
    for field in &dataset.fields {
        if let Ok(parsed) = parse_expression(&field.expression, ExpressionKind::FieldScalar)
            && let Expr::Column {
                name,
                namespace: ColumnNamespace::Physical,
            } = &parsed.root
        {
            map.entry(name.clone()).or_insert(field.datatype);
        }
    }
    map
}

/// 用绑定参数读取 CSV 表头列名列表（不拼接文件路径进 SQL 文本）。
fn read_csv_header_columns(
    conn: &duckdb::Connection,
    csv_path_str: &str,
) -> Result<Vec<String>, MetricQueryError> {
    let mut stmt = conn
        .prepare("DESCRIBE SELECT * FROM read_csv(?, header=true)")
        .map_err(|e| {
            csv_error(
                None,
                "csv_load_failed",
                format!("failed to prepare CSV header scan: {e}"),
            )
        })?;
    let params = [BoundValue::Text(csv_path_str.to_string())];
    let mut cursor = stmt.query(params_from_iter(params.iter())).map_err(|e| {
        csv_error(
            None,
            "csv_load_failed",
            format!("failed to read CSV file: {e}"),
        )
    })?;
    let mut names = Vec::new();
    while let Some(row) = cursor.next().map_err(|e| {
        csv_error(
            None,
            "csv_load_failed",
            format!("failed to read CSV header row: {e}"),
        )
    })? {
        let name = row.get::<_, String>(0).map_err(|e| {
            csv_error(
                None,
                "csv_load_failed",
                format!("failed to read CSV column name: {e}"),
            )
        })?;
        names.push(name);
    }
    if names.is_empty() {
        return Err(csv_error(
            None,
            "csv_load_failed",
            "CSV file has no header columns",
        ));
    }
    Ok(names)
}

/// 构造 `columns={'col':'TYPE',...}` 结构片段（列名单引号双写转义，类型只取白名单常量）。
fn build_columns_struct(header_names: &[String], type_map: &BTreeMap<String, DataType>) -> String {
    let entries: Vec<String> = header_names
        .iter()
        .map(|col| {
            let datatype = type_map
                .get(col.as_str())
                .copied()
                .unwrap_or(DataType::String);
            format!(
                "'{}':'{}'",
                col.replace('\'', "''"),
                duckdb_type_name(datatype)
            )
        })
        .collect();
    format!("{{{}}}", entries.join(","))
}

/// 在指定内存 DuckDB 连接上，按模型字段映射的数据类型将 CSV 导入为单段表名的表。
///
/// # Errors
///
/// - `E_INVALID_QUERY`（`details.reason = "csv_source_not_single_table"`）：`dataset.source` 含 `.` 或非单段合法表名。
/// - `E_INVALID_QUERY`（`details.reason = "csv_load_failed"`）：CSV 文件不存在、读取失败或类型转换/建表失败。
pub fn load_csv_dataset(
    conn: &duckdb::Connection,
    dataset: &DatasetDef,
    csv_path: &Path,
) -> Result<(), MetricQueryError> {
    let source = &dataset.source;
    if source.is_empty() || source.trim() != source || source.contains('.') || source.contains('\0')
    {
        return Err(csv_error(
            Some("dataset.source".to_string()),
            "csv_source_not_single_table",
            "CSV demo requires a single-segment dataset.source table name",
        ));
    }
    let quoted_table = quote_ident(source).map_err(|_| {
        csv_error(
            Some("dataset.source".to_string()),
            "csv_source_not_single_table",
            "dataset.source is not a valid SQL table identifier",
        )
    })?;

    let path_str = csv_path.to_string_lossy().into_owned();
    let header_names = read_csv_header_columns(conn, &path_str)?;
    let type_map = build_physical_type_map(dataset);
    let columns_struct = build_columns_struct(&header_names, &type_map);
    let create_sql = format!(
        "CREATE TABLE {quoted_table} AS SELECT * FROM read_csv(?, header=true, columns={columns_struct}, nullstr='')"
    );
    let mut stmt = conn.prepare(&create_sql).map_err(|e| {
        csv_error(
            None,
            "csv_load_failed",
            format!("failed to prepare CSV import: {e}"),
        )
    })?;
    let params = [BoundValue::Text(path_str)];
    stmt.execute(params_from_iter(params.iter())).map_err(|e| {
        csv_error(
            None,
            "csv_load_failed",
            format!("failed to import CSV rows into typed table: {e}"),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::parse_model;

    fn test_dataset() -> DatasetDef {
        let model = parse_model(
            r#"
name: csv_demo
datasets:
  - name: orders
    source: orders
    primary_key: [order_id]
    fields:
      - {name: order_id, expression: "order_id", datatype: string}
      - {name: paid_at, expression: "source.paid_at", datatype: timestamp}
      - {name: pay_amount, expression: "pay_amount", datatype: number}
      - {name: is_test, expression: "is_test", datatype: boolean}
    metrics:
      - {name: total, label: 总数, expression: COUNT(*)}
      - {name: pay_sum, label: 金额和, expression: SUM(pay_amount)}
"#,
        )
        .unwrap();
        model.datasets.into_iter().next().unwrap()
    }

    #[test]
    fn imports_csv_with_explicit_types_nulls_and_drives_time_query() {
        let csv = "order_id,paid_at,pay_amount,is_test,extra_note\n\
                   O1,2026-12-01 10:00:00,100.5,false,note1\n\
                   O2,,50,true,\n";
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, csv.as_bytes()).unwrap();
        let conn = duckdb::Connection::open_in_memory().unwrap();
        conn.execute_batch("SET memory_limit = '512MB'; SET threads = 4;")
            .unwrap();
        let ds = test_dataset();
        load_csv_dataset(&conn, &ds, file.path()).expect("CSV imports");

        let ty: String = conn
            .query_row("SELECT typeof(paid_at) FROM orders LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(ty, "TIMESTAMP");
        let null_cnt: i64 = conn
            .query_row(
                "SELECT count(*) FROM orders WHERE paid_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(null_cnt, 1);
        let bool_cnt: i64 = conn
            .query_row(
                "SELECT count(*) FROM orders WHERE is_test = true",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bool_cnt, 1);
        let extra_ty: String = conn
            .query_row("SELECT typeof(extra_note) FROM orders LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(extra_ty, "VARCHAR");
    }

    #[test]
    fn rejects_multi_segment_source_and_missing_csv_file() {
        let mut ds = test_dataset();
        ds.source = "catalog.orders".to_string();
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let err = load_csv_dataset(&conn, &ds, Path::new("/tmp/any.csv")).unwrap_err();
        assert_eq!(err.code_str(), "E_INVALID_QUERY");
        assert_eq!(
            err.details()["reason"],
            serde_json::json!("csv_source_not_single_table")
        );

        ds.source = "orders".to_string();
        let err2 = load_csv_dataset(
            &conn,
            &ds,
            Path::new("/tmp/definitely_nonexistent_csv_abc_123.csv"),
        )
        .unwrap_err();
        assert_eq!(err2.code_str(), "E_INVALID_QUERY");
        assert_eq!(
            err2.details()["reason"],
            serde_json::json!("csv_load_failed")
        );
    }
}
