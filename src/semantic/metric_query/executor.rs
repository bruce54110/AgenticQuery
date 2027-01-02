use duckdb::params_from_iter;
use duckdb::types::ValueRef;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::duck::{timestamp_micros_to_local_string, value_ref_to_json};
use crate::semantic::ModelFile;

use super::compiler::compile_validated;
use super::error::MetricQueryError;
use super::request::validate_query_params;

/// 指标查询在真实引擎上的执行结果（列顺序与行内位置一一对应）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricQueryResult {
    /// 模型逻辑名（`model.name`）。
    pub model: String,
    /// 有序列名列表（与 `CompiledMetricQuery.columns` 一致）。
    pub columns: Vec<String>,
    /// 行值列表，每行长度恒等于 `columns.len()`。
    pub rows: Vec<Vec<Value>>,
    /// 行数，恒等于 `rows.len()`。
    pub row_count: u64,
    /// 本次实际生效的口径回显对象（必填，非可选）。
    pub applied: super::applied::AppliedMetadata,
}

/// 把引擎单元格值转换为符合契约的 JSON：
/// Decimal 归一为 JSON Number（整数形态优先），timestamp 维度按 YYYY-MM-DD HH:MM:SS 字符串输出，其余复用通用转换。
fn metric_value_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Decimal(d) => {
            let s = d.to_string();
            if let Ok(i) = s.parse::<i64>() {
                json!(i)
            } else if let Ok(f) = s.parse::<f64>() {
                if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 {
                    json!(f as i64)
                } else {
                    json!(f)
                }
            } else {
                value_ref_to_json(v)
            }
        }
        ValueRef::Timestamp(unit, val) => {
            Value::String(timestamp_micros_to_local_string(unit.to_micros(val)))
        }
        other => value_ref_to_json(other),
    }
}

/// 校验并编译单数据集指标查询后在给定的真实 DuckDB 连接上参数绑定执行。
///
/// 内部先调用 `validate_query_params` 与共享编译器 `compile_validated`；遇到前置错误立即返回，不执行 SQL。
///
/// # Errors
///
/// - 与 `compile_metric_query` 相同的全部前置校验错误（含参数权限码、5 个时间口径码与 4 个关联路径/权限码）。
/// - `QueryExecutionFailed`（`QUERY_EXECUTION_FAILED`）：底层 `prepare` 或执行失败，原始 `duckdb::Error` 可通过 `Error::source()` 获取。
pub fn execute_metric_query(
    conn: &duckdb::Connection,
    model: &ModelFile,
    request: &Value,
) -> Result<MetricQueryResult, MetricQueryError> {
    let validated = validate_query_params(model, request)?;
    let compiled = compile_validated(model, &validated)?;
    let mut stmt = conn.prepare(&compiled.sql).map_err(|e| {
        MetricQueryError::query_execution_failed("failed to prepare metric query", e)
    })?;
    let mut cursor = stmt
        .query(params_from_iter(compiled.params.iter()))
        .map_err(|e| {
            MetricQueryError::query_execution_failed("failed to execute metric query", e)
        })?;

    let mut rows_out = Vec::new();
    while let Some(row) = cursor.next().map_err(|e| {
        MetricQueryError::query_execution_failed("failed to read metric query row", e)
    })? {
        let mut row_vals = Vec::with_capacity(compiled.columns.len());
        for i in 0..compiled.columns.len() {
            let cell = row.get_ref(i).map_err(|e| {
                MetricQueryError::query_execution_failed("failed to read metric query cell", e)
            })?;
            row_vals.push(metric_value_to_json(cell));
        }
        rows_out.push(row_vals);
    }

    let row_count = rows_out.len() as u64;
    Ok(MetricQueryResult {
        model: model.name.clone(),
        columns: compiled.columns,
        rows: rows_out,
        row_count,
        applied: super::applied::build_applied(model, &validated),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_and_timestamp_conversions_match_domain_contract() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let mut stmt = conn
            .prepare("SELECT CAST('12.50' AS DECIMAL(10,2)), CAST('-3' AS DECIMAL(10,2)), TIMESTAMP '2026-12-01 10:00:00.25'")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        let row = rows.next().unwrap().unwrap();
        let d1 = metric_value_to_json(row.get_ref(0).unwrap());
        let d2 = metric_value_to_json(row.get_ref(1).unwrap());
        let ts = metric_value_to_json(row.get_ref(2).unwrap());
        assert_eq!(d1, json!(12.5));
        assert_eq!(d2, json!(-3));
        assert_eq!(ts, json!("2026-12-01 10:00:00.25"));
    }
}
