use std::collections::BTreeSet;

use crate::model::BoundValue;
use crate::semantic::{Expr, ExprSummary, ExpressionKind, ModelFile, parse_expression};

use super::compiler::{
    ColumnContext, ColumnRefMode, FieldAstCache, SqlFragment, build_from_fragment,
    build_group_fragment, build_order_fragment, compile_expr, filter_fragment, join_fragments,
    quote_ident, quote_source,
};
use super::error::MetricQueryError;
use super::join::DimJoinSpec;
use super::request::{FieldRef, ValidatedQuery};

/// 构造内部模型引用不一致的 `E_INVALID_QUERY` 防御错误。
fn invalid_model_err(message: &str) -> MetricQueryError {
    MetricQueryError::invalid_query(
        Some("dataset".to_string()),
        message.to_string(),
        serde_json::json!({"reason": "invalid_model"}),
    )
}

/// 给片段拼接 `AS "别名"` 后缀（保留片段绑定参数）。
fn with_alias(mut frag: SqlFragment, alias: &str) -> Result<SqlFragment, MetricQueryError> {
    frag.push(SqlFragment::raw(format!(" AS {}", quote_ident(alias)?)));
    Ok(frag)
}

/// 用 `MIN(...)` 包裹片段以满足阶段 1 非分组列聚合要求（保留内部参数）。
fn wrap_min(inner: SqlFragment) -> SqlFragment {
    let mut out = SqlFragment::raw("MIN(");
    out.push(inner);
    out.push(SqlFragment::raw(")"));
    out
}

/// 解析本次请求的全部指标 AST（返回顺序与 `validated.metrics` 一一对应）。
fn parse_requested_metrics(
    model: &ModelFile,
    validated: &ValidatedQuery,
) -> Result<Vec<Expr>, MetricQueryError> {
    let main_ds = model
        .datasets
        .first()
        .ok_or_else(|| invalid_model_err("model must declare datasets"))?;
    let mut exprs = Vec::with_capacity(validated.metrics.len());
    for &m_idx in &validated.metrics {
        let metric = main_ds
            .metrics
            .get(m_idx)
            .ok_or_else(|| invalid_model_err("metric index out of bounds"))?;
        let parsed = parse_expression(&metric.expression, ExpressionKind::MetricAggregate)
            .map_err(|e| {
                MetricQueryError::invalid_query(
                    None,
                    format!(
                        "invalid metric expression '{}': {}",
                        metric.name,
                        e.message()
                    ),
                    serde_json::json!({"reason": "invalid_model_expression"}),
                )
            })?;
        exprs.push(parsed.root);
    }
    Ok(exprs)
}

/// 按字段引用所属数据集选择正确表别名前缀生成字段标量片段。
fn field_sql_for_ref(
    fref: &FieldRef,
    specs: &[DimJoinSpec],
    cache: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    if fref.dataset_index == 0 {
        return cache.field_sql(0, fref.field_index, Some("base"));
    }
    let spec = specs
        .iter()
        .find(|s| s.dataset_index == fref.dataset_index)
        .ok_or_else(|| invalid_model_err("missing dimension join spec for referenced dataset"))?;
    cache.field_sql(fref.dataset_index, fref.field_index, Some(&spec.alias))
}

/// 生成最外层 SELECT 投影片段（维度引用去重子查询 `g{i}` 并起原始字符串别名，指标用 Stage1 列模式编译）。
fn build_outer_select(
    model: &ModelFile,
    validated: &ValidatedQuery,
    metric_asts: &[Expr],
    cache: &mut FieldAstCache<'_>,
) -> Result<(SqlFragment, Vec<String>), MetricQueryError> {
    let main_ds = model
        .datasets
        .first()
        .ok_or_else(|| invalid_model_err("model must declare datasets"))?;
    let mut columns = Vec::with_capacity(validated.dimensions.len() + validated.metrics.len());
    let mut projections = Vec::with_capacity(columns.capacity());

    for (i, fref) in validated.dimensions.iter().enumerate() {
        let col_ref = SqlFragment::raw(quote_ident(&format!("g{i}"))?);
        projections.push(with_alias(col_ref, &fref.raw)?);
        columns.push(fref.raw.clone());
    }
    let stage1_ctx = ColumnContext {
        logical_dataset_index: 0,
        mode: ColumnRefMode::Stage1Columns,
    };
    for (i, ast) in metric_asts.iter().enumerate() {
        let metric_name = &main_ds
            .metrics
            .get(validated.metrics[i])
            .ok_or_else(|| invalid_model_err("metric index out of bounds"))?
            .name;
        let agg_frag = compile_expr(ast, cache, stage1_ctx)?.wrapped();
        projections.push(with_alias(agg_frag, metric_name)?);
        columns.push(metric_name.clone());
    }
    let mut select = SqlFragment::raw("SELECT ");
    select.push(join_fragments(projections, ", "));
    Ok((select, columns))
}

/// 生成阶段 1 去重子查询的 SELECT 投影片段：分组键 `g{i}` + 主键 `__pk{j}` + 度量输入列 `MIN(...)`。
fn build_stage_a_select(
    model: &ModelFile,
    validated: &ValidatedQuery,
    metric_asts: &[Expr],
    cache: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let main_ds = model
        .datasets
        .first()
        .ok_or_else(|| invalid_model_err("model must declare datasets"))?;
    let mut items = Vec::new();

    for (i, fref) in validated.dimensions.iter().enumerate() {
        let frag = field_sql_for_ref(fref, &validated.join_specs, cache)?;
        items.push(with_alias(frag, &format!("g{i}"))?);
    }
    for (j, pk_name) in main_ds.primary_key.iter().enumerate() {
        let pk_idx = main_ds
            .fields
            .iter()
            .position(|f| &f.name == pk_name)
            .ok_or_else(|| invalid_model_err("primary key field missing from dataset fields"))?;
        let frag = cache.field_sql(0, pk_idx, Some("base"))?;
        items.push(with_alias(frag, &format!("__pk{j}"))?);
    }

    let mut logical_inputs = BTreeSet::new();
    let mut physical_inputs = BTreeSet::new();
    for ast in metric_asts {
        let summary = ExprSummary::from_expr(ast);
        logical_inputs.extend(summary.logical_fields);
        physical_inputs.extend(summary.physical_columns);
    }
    for logical_name in &logical_inputs {
        let field_idx = main_ds
            .fields
            .iter()
            .position(|f| &f.name == logical_name)
            .ok_or_else(|| invalid_model_err("metric logical field missing from main dataset"))?;
        let frag = wrap_min(cache.field_sql(0, field_idx, Some("base"))?);
        items.push(with_alias(frag, logical_name)?);
    }
    for phys_name in &physical_inputs {
        let col_expr = SqlFragment::raw(format!(
            "{}.{}",
            quote_ident("base")?,
            quote_ident(phys_name)?
        ));
        let frag = wrap_min(col_expr);
        items.push(with_alias(frag, &format!("__src_{phys_name}"))?);
    }

    let mut select = SqlFragment::raw("SELECT ");
    select.push(join_fragments(items, ", "));
    Ok(select)
}

/// 在主表内层源子查询 `FROM (SELECT ...) AS base` 后追加每张维表恰好一次的 LEFT JOIN 片段。
fn build_stage_a_from(
    model: &ModelFile,
    validated: &ValidatedQuery,
    cache: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let mut from = build_from_fragment(model, validated, cache)?;
    for spec in &validated.join_specs {
        let dim_ds = model
            .datasets
            .get(spec.dataset_index)
            .ok_or_else(|| invalid_model_err("dimension dataset index out of bounds"))?;
        let mut join_frag = SqlFragment::raw(format!(
            " LEFT JOIN {} AS {} ON ",
            quote_source(&dim_ds.source)?,
            quote_ident(&spec.alias)?
        ));
        let mut pairs = Vec::with_capacity(spec.from_columns.len());
        for (&from_col, &to_col) in spec.from_columns.iter().zip(spec.to_columns.iter()) {
            let left = cache.field_sql(0, from_col, Some("base"))?;
            let right = cache.field_sql(spec.dataset_index, to_col, Some(&spec.alias))?;
            pairs.push(join_fragments(vec![left, SqlFragment::raw(" = "), right], "").wrapped());
        }
        join_frag.push(join_fragments(pairs, " AND ").wrapped());
        from.push(join_frag);
    }
    Ok(from)
}

/// 生成关联结果上去重前的请求过滤 `WHERE` 片段（主表字段带 `base` 前缀、维表字段带维表别名前缀）。
fn build_stage_a_where(
    validated: &ValidatedQuery,
    cache: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let mut parts = Vec::with_capacity(validated.filters.len());
    for f in &validated.filters {
        let lhs = field_sql_for_ref(&f.field_ref, &validated.join_specs, cache)?;
        parts.push(filter_fragment(lhs, f.op, &f.value)?);
    }
    if parts.is_empty() {
        return Ok(SqlFragment::raw(""));
    }
    let mut where_frag = SqlFragment::raw("WHERE ");
    where_frag.push(join_fragments(parts, " AND "));
    Ok(where_frag)
}

/// 用两阶段行身份去重结构组装参数化 SQL（供 `compile_validated` 在 `join_specs` 非空时调用）。
pub(crate) fn build_dedup_validated(
    model: &ModelFile,
    validated: &ValidatedQuery,
) -> Result<super::compiler::CompiledMetricQuery, MetricQueryError> {
    let mut cache = FieldAstCache::new(
        model
            .datasets
            .first()
            .ok_or_else(|| invalid_model_err("model must declare datasets"))?,
        model,
    );
    let metric_asts = parse_requested_metrics(model, validated)?;
    let outer_select = build_outer_select(model, validated, &metric_asts, &mut cache)?;
    let inner_a = build_inner_dedup_fragment(model, validated, &metric_asts, &mut cache)?;
    let limit_frag = SqlFragment {
        sql: "LIMIT ?".to_string(),
        params: vec![BoundValue::Int(validated.limit)],
    };

    let combined = join_fragments(
        vec![
            outer_select.0,
            inner_a,
            build_group_fragment(validated),
            build_order_fragment(validated),
            limit_frag,
        ],
        " ",
    );
    Ok(super::compiler::CompiledMetricQuery {
        sql: combined.sql,
        params: combined.params,
        columns: outer_select.1,
    })
}

/// 把阶段 1 四段（SELECT/FROM/请求 WHERE/GROUP BY）合并并包装成 `FROM (...) AS "dedup"` 片段。
fn build_inner_dedup_fragment(
    model: &ModelFile,
    validated: &ValidatedQuery,
    metric_asts: &[Expr],
    cache: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let main_ds = model
        .datasets
        .first()
        .ok_or_else(|| invalid_model_err("model must declare datasets"))?;
    let pk_count = main_ds.primary_key.len();
    let key_count = validated.dimensions.len() + pk_count;
    if key_count == 0 {
        return Err(invalid_model_err(
            "deduplication requires non-empty key columns",
        ));
    }
    let positions: Vec<String> = (1..=key_count).map(|n| n.to_string()).collect();
    let inner = join_fragments(
        vec![
            build_stage_a_select(model, validated, metric_asts, cache)?,
            build_stage_a_from(model, validated, cache)?,
            build_stage_a_where(validated, cache)?,
            SqlFragment::raw(format!("GROUP BY {}", positions.join(", "))),
        ],
        " ",
    );
    Ok(SqlFragment {
        sql: format!("FROM ({}) AS \"dedup\"", inner.sql),
        params: inner.params,
    })
}
