use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::model::BoundValue;
use crate::semantic::{
    AggFunc, BinaryOp, ColumnNamespace, DatasetDef, Expr, ExpressionKind, FieldDef, FilterOpKind,
    MetricDef, ModelFile, parse_expression,
};

use super::error::MetricQueryError;
use super::request::{ValidatedQuery, validate_query_params};

const MAX_IDENT_CHARS: usize = 128;
const MAX_SOURCE_CHARS: usize = 256;

/// 单数据集指标查询的参数化 SQL 编译产物。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledMetricQuery {
    /// 参数化 SELECT SQL 文本（只含 `?` 占位符）。
    pub sql: String,
    /// 与 `sql` 中 `?` 从左到右一一对应的绑定参数列表。
    pub params: Vec<BoundValue>,
    /// 最外层投影的有序列名（先请求维度后请求指标）。
    pub columns: Vec<String>,
}

pub(crate) struct SqlFragment {
    /// SQL 文本片段。
    pub sql: String,
    /// 该片段内 `?` 按顺序对应的绑定参数。
    pub params: Vec<BoundValue>,
}

impl SqlFragment {
    /// 创建零绑定参数的纯 SQL 文本片段（运算符、括号、关键字或安全转义后的标识符）。
    pub(crate) fn raw(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            params: Vec::new(),
        }
    }

    /// 创建单个 ? 占位符片段，并立即把对应值放入参数列表。
    pub(crate) fn param(param: BoundValue) -> Self {
        Self {
            sql: "?".to_string(),
            params: vec![param],
        }
    }

    /// 把另一个片段接在当前片段尾部：SQL 拼接与参数 extend 同步发生，保证顺序不脱节。
    pub(crate) fn push(&mut self, other: SqlFragment) {
        self.sql.push_str(&other.sql);
        self.params.extend(other.params);
    }

    /// 给片段的 SQL 外层包一层圆括号（参数不变），保证字段展开或嵌套运算优先级不被破坏。
    pub(crate) fn wrapped(mut self) -> Self {
        self.sql = format!("({})", self.sql);
        self
    }
}

/// 用指定分隔符连接多个非空片段，严格按片段输入顺序累加 SQL 文本与参数。
pub(crate) fn join_fragments(parts: Vec<SqlFragment>, separator: &str) -> SqlFragment {
    let mut out = SqlFragment::raw(String::new());
    let mut first = true;
    for part in parts {
        if part.sql.is_empty() {
            continue;
        }
        if !first {
            out.push(SqlFragment::raw(separator));
        }
        out.push(part);
        first = false;
    }
    out
}

/// 对单个物理列/输出别名做双引号转义（内部 " 双写），并拒绝空串、NUL 或超 128 字符标识符。
pub(crate) fn quote_ident(name: &str) -> Result<String, MetricQueryError> {
    if name.is_empty() || name.contains('\0') || name.chars().count() > MAX_IDENT_CHARS {
        return Err(MetricQueryError::invalid_query(
            None,
            "invalid SQL identifier length or NUL character",
            serde_json::json!({"reason": "invalid_identifier"}),
        ));
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

/// 把 dataset.source（单段或多段点分表路径）逐段校验并双引号转义后用 . 连接。
/// 拒绝空段、首尾空格、NUL 或超 256/128 长度，避免字符串直拼表名造成注入。
pub(crate) fn quote_source(source: &str) -> Result<String, MetricQueryError> {
    if source.is_empty()
        || source.trim() != source
        || source.len() > MAX_SOURCE_CHARS
        || source.contains('\0')
    {
        return Err(invalid_source_error());
    }
    let mut quoted = Vec::new();
    for segment in source.split('.') {
        if segment.is_empty() || segment.chars().count() > MAX_IDENT_CHARS || segment.contains('\0')
        {
            return Err(invalid_source_error());
        }
        quoted.push(quote_ident(segment)?);
    }
    Ok(quoted.join("."))
}

/// 构造 source 表路径非法错误（E_INVALID_QUERY，details.reason = invalid_source）。
fn invalid_source_error() -> MetricQueryError {
    MetricQueryError::invalid_query(
        Some("dataset.source".to_string()),
        "dataset source is not a valid dotted table identifier",
        serde_json::json!({"reason": "invalid_source"}),
    )
}

pub(crate) struct FieldAstCache<'m> {
    /// 主事实数据集（`datasets[0]`）的只读引用，供非维表直接路径使用。
    pub dataset: &'m DatasetDef,
    /// 完整模型引用，供多数据集字段标量 AST 解析使用。
    pub model: &'m ModelFile,
    exprs: BTreeMap<(usize, usize), Expr>,
}

impl<'m> FieldAstCache<'m> {
    /// 为单次编译创建字段标量 AST 缓存（键为 `(dataset_index, field_index)`）。
    pub(crate) fn new(dataset: &'m DatasetDef, model: &'m ModelFile) -> Self {
        Self {
            dataset,
            model,
            exprs: BTreeMap::new(),
        }
    }

    /// 在主事实数据集字段列表中按名称精确查找下标（供模型内部过滤片段解析字段名）。
    fn field_index(&self, name: &str) -> Result<usize, MetricQueryError> {
        self.dataset
            .fields
            .iter()
            .position(|f| f.name == name)
            .ok_or_else(|| {
                MetricQueryError::name_not_found(
                    None,
                    format!("unknown field '{name}' in target dataset"),
                    serde_json::json!({"field": name}),
                )
            })
    }

    /// 取指定数据集字段的标量 AST：命中缓存返回克隆，未命中用 01 `FieldScalar` 解析后缓存。
    pub(crate) fn field_expr(
        &mut self,
        dataset_index: usize,
        field_index: usize,
    ) -> Result<Expr, MetricQueryError> {
        if let Some(expr) = self.exprs.get(&(dataset_index, field_index)) {
            return Ok(expr.clone());
        }
        let field = self
            .model
            .datasets
            .get(dataset_index)
            .and_then(|ds| ds.fields.get(field_index))
            .ok_or_else(|| {
                MetricQueryError::invalid_query(
                    Some("dataset".to_string()),
                    "field index out of bounds",
                    serde_json::json!({"reason": "invalid_model"}),
                )
            })?;
        let parsed =
            parse_expression(&field.expression, ExpressionKind::FieldScalar).map_err(|e| {
                MetricQueryError::invalid_query(
                    None,
                    format!("invalid field expression '{}': {}", field.name, e.message()),
                    serde_json::json!({"reason": "invalid_model_expression"}),
                )
            })?;
        self.exprs
            .insert((dataset_index, field_index), parsed.root.clone());
        Ok(parsed.root)
    }

    /// 把指定数据集字段的标量表达式编译为括号包裹片段，物理列可带表别名前缀。
    pub(crate) fn field_sql(
        &mut self,
        dataset_index: usize,
        field_index: usize,
        physical_prefix: Option<&str>,
    ) -> Result<SqlFragment, MetricQueryError> {
        let expr = self.field_expr(dataset_index, field_index)?;
        let ctx = ColumnContext {
            logical_dataset_index: dataset_index,
            mode: ColumnRefMode::SourceColumns { physical_prefix },
        };
        Ok(compile_expr(&expr, self, ctx)?.wrapped())
    }
}

/// AST 编译时物理列与逻辑列的引用解析模式（`Copy` 值语义，递归传递无需重借用）。
#[derive(Clone, Copy)]
pub(crate) enum ColumnRefMode<'p> {
    /// 在源表/关联行作用域编译：`Logical` 展开为字段标量，`Physical` 按需加表别名前缀。
    SourceColumns {
        /// 物理列所属表别名前缀（`None` 表示不加前缀，用于非 JOIN 直接路径与内层单子查询）。
        physical_prefix: Option<&'p str>,
    },
    /// 在去重子查询外层编译指标：列引用直接映射到去重后输出列别名。
    Stage1Columns,
}

/// `compile_expr` 的纯值上下文（只含可复制字段，按值传递）。
#[derive(Clone, Copy)]
pub(crate) struct ColumnContext<'p> {
    /// `Logical` 字段引用所属数据集在 `model.datasets` 中的下标（主表指标为 0）。
    pub logical_dataset_index: usize,
    /// 当前列解析模式。
    pub mode: ColumnRefMode<'p>,
}

/// 构造主事实指标/字段在非维表直接路径上的默认编译上下文（不加表别名前缀，保持 03 SQL 不变）。
pub(crate) fn main_default_context() -> ColumnContext<'static> {
    ColumnContext {
        logical_dataset_index: 0,
        mode: ColumnRefMode::SourceColumns {
            physical_prefix: None,
        },
    }
}

/// 把 AST 数字原文依次尝试解析为 i64、u64 或有限 f64 参数；超出可表示范围时报错而非静默截断。
fn number_literal_to_param(raw: &str) -> Result<BoundValue, MetricQueryError> {
    if let Ok(i) = raw.parse::<i64>() {
        return Ok(BoundValue::Int(i));
    }
    if let Ok(u) = raw.parse::<u64>() {
        return Ok(BoundValue::UInt(u));
    }
    if let Ok(f) = raw.parse::<f64>()
        && f.is_finite()
    {
        return Ok(BoundValue::Float(f));
    }
    Err(MetricQueryError::invalid_query(
        None,
        "numeric literal out of supported range",
        serde_json::json!({"reason": "invalid_numeric_literal"}),
    ))
}

/// 把已校验的非 null JSON 标量转换为 BoundValue（布尔走 Bool 参数而非整数 0/1，避免与布尔列比较类型冲突）。
pub(crate) fn json_to_param(value: &Value) -> Result<BoundValue, MetricQueryError> {
    match value {
        Value::String(s) => Ok(BoundValue::Text(s.clone())),
        Value::Bool(b) => Ok(BoundValue::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(BoundValue::Int(i))
            } else if let Some(u) = n.as_u64() {
                Ok(BoundValue::UInt(u))
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                Ok(BoundValue::Float(f))
            } else {
                Err(MetricQueryError::invalid_query(
                    None,
                    "numeric filter value out of supported range",
                    serde_json::json!({"reason": "numeric_value_range"}),
                ))
            }
        }
        _ => Err(MetricQueryError::invalid_query(
            None,
            "filter value must be a non-null scalar",
            serde_json::json!({"reason": "scalar_required"}),
        )),
    }
}

/// 把 BinaryOp 枚举映射为固定 SQL 运算符符号（Ne 沿用项目惯用的 <>）。
fn binary_op_sql(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::Eq => "=",
        BinaryOp::Ne => "<>",
        BinaryOp::Lt => "<",
        BinaryOp::Lte => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::Gte => ">=",
        BinaryOp::And => "AND",
        BinaryOp::Or => "OR",
    }
}

/// 把聚合函数枚举映射为 SQL 聚合函数名。
fn agg_func_sql(func: AggFunc) -> &'static str {
    match func {
        AggFunc::Sum => "SUM",
        AggFunc::Count => "COUNT",
        AggFunc::Avg => "AVG",
        AggFunc::Min => "MIN",
        AggFunc::Max => "MAX",
    }
}

/// 编译表达式内部的 IN / NOT IN 字面量列表：每个元素单独生成 ? 占位，杜绝列表字符串拼接。
fn compile_in_list(
    inner: &Expr,
    items: &[Expr],
    negated: bool,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    if items.is_empty() {
        return Err(MetricQueryError::invalid_query(
            None,
            "IN list must not be empty",
            serde_json::json!({"reason": "empty_in_list"}),
        ));
    }
    let lhs = compile_expr(inner, cache, ctx)?;
    let parts: Vec<SqlFragment> = items
        .iter()
        .map(|item| compile_expr(item, cache, ctx))
        .collect::<Result<_, _>>()?;
    let list = join_fragments(parts, ", ");
    let mut out = lhs;
    out.push(SqlFragment::raw(if negated {
        " NOT IN ("
    } else {
        " IN ("
    }));
    out.push(list);
    out.push(SqlFragment::raw(")"));
    Ok(out.wrapped())
}

/// 编译搜索式 CASE WHEN 分支与可选 ELSE，条件与结果表达式按出现顺序写入参数列表。
fn compile_case_when(
    arms: &[(Expr, Expr)],
    else_expr: &Option<Box<Expr>>,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let mut frag = SqlFragment::raw("CASE");
    for (cond, val) in arms {
        frag.push(SqlFragment::raw(" WHEN "));
        frag.push(compile_expr(cond, cache, ctx)?);
        frag.push(SqlFragment::raw(" THEN "));
        frag.push(compile_expr(val, cache, ctx)?);
    }
    if let Some(default_val) = else_expr {
        frag.push(SqlFragment::raw(" ELSE "));
        frag.push(compile_expr(default_val, cache, ctx)?);
    }
    frag.push(SqlFragment::raw(" END"));
    Ok(frag.wrapped())
}

/// 编译固定双参数的标量函数（COALESCE / NULLIF），外层统一加括号保持优先级。
fn compile_call_pair(
    name: &str,
    a: &Expr,
    b: &Expr,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let fa = compile_expr(a, cache, ctx)?;
    let fb = compile_expr(b, cache, ctx)?;
    let mut frag = SqlFragment::raw(format!("{name}("));
    frag.push(fa);
    frag.push(SqlFragment::raw(", "));
    frag.push(fb);
    frag.push(SqlFragment::raw(")"));
    Ok(frag.wrapped())
}

/// 编译白名单聚合调用，保留 DuckDB 原生 FILTER (WHERE ...) 子句：
/// 由引擎原生处理空匹配下 SUM=null、COUNT=0 语义，避免改写 CASE WHEN 时误删分组或写错 ELSE 0。
fn compile_agg_node(
    func: AggFunc,
    arg: &Option<Box<Expr>>,
    distinct: bool,
    filter: &Option<Box<Expr>>,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    if arg.is_none() && func != AggFunc::Count {
        return Err(MetricQueryError::invalid_query(
            None,
            "only COUNT accepts '*'",
            serde_json::json!({"reason": "invalid_aggregate_star"}),
        ));
    }
    if distinct && func != AggFunc::Count {
        return Err(MetricQueryError::invalid_query(
            None,
            "DISTINCT is only supported for COUNT",
            serde_json::json!({"reason": "invalid_aggregate_distinct"}),
        ));
    }
    let mut frag = SqlFragment::raw(format!("{}(", agg_func_sql(func)));
    match arg {
        None => frag.push(SqlFragment::raw("*")),
        Some(a) => {
            if distinct {
                frag.push(SqlFragment::raw("DISTINCT "));
            }
            frag.push(compile_expr(a, cache, ctx)?);
        }
    }
    frag.push(SqlFragment::raw(")"));
    if let Some(cond) = filter {
        frag.push(SqlFragment::raw(" FILTER (WHERE "));
        frag.push(compile_expr(cond, cache, ctx)?);
        frag.push(SqlFragment::raw(")"));
    }
    Ok(frag.wrapped())
}

/// 递归遍历 01 受限表达式 AST 生成参数化 SQL 片段；
/// 只有编译器根据枚举生成的运算符/函数名进入 SQL 文本，所有字符串/数值/布尔常量一律参数化。
/// 编译列引用节点：按 `ColumnRefMode` 选择物理列前缀、展开主表字段标量或映射去重后列别名。
fn compile_column_node(
    name: &str,
    namespace: ColumnNamespace,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    match ctx.mode {
        ColumnRefMode::SourceColumns { physical_prefix } => match namespace {
            ColumnNamespace::Physical => match physical_prefix {
                Some(p) => Ok(SqlFragment::raw(format!(
                    "{}.{}",
                    quote_ident(p)?,
                    quote_ident(name)?
                ))),
                None => Ok(SqlFragment::raw(quote_ident(name)?)),
            },
            ColumnNamespace::Logical => {
                let ds = cache
                    .model
                    .datasets
                    .get(ctx.logical_dataset_index)
                    .ok_or_else(|| {
                        MetricQueryError::invalid_query(
                            Some("dataset".to_string()),
                            "logical dataset index out of bounds",
                            serde_json::json!({"reason": "invalid_model"}),
                        )
                    })?;
                let idx = ds
                    .fields
                    .iter()
                    .position(|f| f.name.as_str() == name)
                    .ok_or_else(|| {
                        MetricQueryError::name_not_found(
                            None,
                            format!("unknown field '{name}' in target dataset"),
                            serde_json::json!({"field": name}),
                        )
                    })?;
                cache.field_sql(ctx.logical_dataset_index, idx, physical_prefix)
            }
        },
        ColumnRefMode::Stage1Columns => match namespace {
            ColumnNamespace::Logical => Ok(SqlFragment::raw(quote_ident(name)?)),
            ColumnNamespace::Physical => {
                Ok(SqlFragment::raw(quote_ident(&format!("__src_{name}"))?))
            }
        },
    }
}

pub(crate) fn compile_expr(
    expr: &Expr,
    cache: &mut FieldAstCache<'_>,
    ctx: ColumnContext<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    match expr {
        Expr::Column { name, namespace } => compile_column_node(name, *namespace, cache, ctx),
        Expr::Number { raw } => Ok(SqlFragment::param(number_literal_to_param(raw)?)),
        Expr::Text(s) => Ok(SqlFragment::param(BoundValue::Text(s.clone()))),
        Expr::Bool(b) => Ok(SqlFragment::param(BoundValue::Bool(*b))),
        Expr::Null => Ok(SqlFragment::raw("NULL")),
        Expr::UnaryNeg(child) => {
            let inner = compile_expr(child, cache, ctx)?.wrapped();
            let mut prefix = SqlFragment::raw("-");
            prefix.push(inner);
            Ok(prefix.wrapped())
        }
        Expr::Not(child) => {
            let inner = compile_expr(child, cache, ctx)?;
            let mut frag = SqlFragment::raw("NOT ");
            frag.push(inner);
            Ok(frag.wrapped())
        }
        Expr::Binary { op, left, right } => {
            let l = compile_expr(left, cache, ctx)?;
            let r = compile_expr(right, cache, ctx)?;
            let mut frag = SqlFragment::raw(String::new());
            frag.push(l);
            frag.push(SqlFragment::raw(format!(" {} ", binary_op_sql(*op))));
            frag.push(r);
            Ok(frag.wrapped())
        }
        Expr::InList {
            expr: inner,
            items,
            negated,
        } => compile_in_list(inner, items, *negated, cache, ctx),
        Expr::IsNull {
            expr: inner,
            negated,
        } => {
            let lhs = compile_expr(inner, cache, ctx)?;
            let mut out = lhs;
            out.push(SqlFragment::raw(if *negated {
                " IS NOT NULL"
            } else {
                " IS NULL"
            }));
            Ok(out.wrapped())
        }
        Expr::CaseWhen { arms, else_expr } => compile_case_when(arms, else_expr, cache, ctx),
        Expr::Coalesce(a, b) => compile_call_pair("COALESCE", a, b, cache, ctx),
        Expr::NullIf(a, b) => compile_call_pair("NULLIF", a, b, cache, ctx),
        Expr::Agg {
            func,
            arg,
            distinct,
            filter,
        } => compile_agg_node(*func, arg, *distinct, filter, cache, ctx),
    }
}

/// 用公共左操作数片段（已展开的字段表达式）生成单个过滤条件片段：
/// 比较/in 绑定对应个数的参数，is_null 直接生成 IS NULL 不消耗参数。请求过滤与模型过滤共用本函数。
pub(crate) fn filter_fragment(
    lhs: SqlFragment,
    op: FilterOpKind,
    value: &Value,
) -> Result<SqlFragment, MetricQueryError> {
    match op {
        FilterOpKind::Eq
        | FilterOpKind::Ne
        | FilterOpKind::Gt
        | FilterOpKind::Gte
        | FilterOpKind::Lt
        | FilterOpKind::Lte => {
            let op_str = match op {
                FilterOpKind::Eq => "=",
                FilterOpKind::Ne => "<>",
                FilterOpKind::Gt => ">",
                FilterOpKind::Gte => ">=",
                FilterOpKind::Lt => "<",
                FilterOpKind::Lte => "<=",
                FilterOpKind::In | FilterOpKind::IsNull => {
                    return Err(MetricQueryError::invalid_query(
                        None,
                        "non-comparison operator passed to comparison builder",
                        serde_json::json!({"reason": "invalid_operator"}),
                    ));
                }
            };
            let mut out = lhs;
            out.push(SqlFragment::raw(format!(" {op_str} ")));
            out.push(SqlFragment::param(json_to_param(value)?));
            Ok(out.wrapped())
        }
        FilterOpKind::In => {
            let arr = value.as_array().filter(|a| !a.is_empty()).ok_or_else(|| {
                MetricQueryError::invalid_query(
                    None,
                    "IN filter value must be a non-empty array",
                    serde_json::json!({"reason": "invalid_in_value"}),
                )
            })?;
            let mut ph = SqlFragment::raw(String::new());
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    ph.push(SqlFragment::raw(", "));
                }
                ph.push(SqlFragment::param(json_to_param(item)?));
            }
            let mut out = lhs;
            out.push(SqlFragment::raw(" IN ("));
            out.push(ph);
            out.push(SqlFragment::raw(")"));
            Ok(out.wrapped())
        }
        FilterOpKind::IsNull => {
            let mut out = lhs;
            out.push(SqlFragment::raw(" IS NULL"));
            Ok(out.wrapped())
        }
    }
}

/// 把模型内部的 FilterParam（fixed_filters 或 policy 过滤）转成内层过滤片段；允许引用 exposed=false 字段。
fn model_filter_fragment(
    param: &crate::semantic::FilterParam,
    fields: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let idx = fields.field_index(&param.field)?;
    let lhs = fields.field_sql(0, idx, None)?;
    filter_fragment(lhs, param.op, &param.value)
}

/// 生成最外层 SELECT 投影片段：先按请求顺序输出维度（逻辑字段名作别名），再输出指标（指标 key 作别名），
/// 绝不把底层多余列或内部过滤辅助列带入最外层结果。
fn build_select_fragment(
    validated: &ValidatedQuery,
    fields: &mut FieldAstCache<'_>,
) -> Result<(SqlFragment, Vec<String>), MetricQueryError> {
    let mut columns = Vec::with_capacity(validated.dimensions.len() + validated.metrics.len());
    let mut projections = Vec::with_capacity(validated.dimensions.len() + validated.metrics.len());

    for fref in &validated.dimensions {
        let field_idx = fref.field_index;
        let field: &FieldDef = &fields.dataset.fields[field_idx];
        let lhs = fields.field_sql(0, field_idx, None)?;
        columns.push(field.name.clone());
        projections.push(projection_fragment(lhs, &field.name)?);
    }

    for &metric_idx in &validated.metrics {
        let metric: &MetricDef = &fields.dataset.metrics[metric_idx];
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
        let agg_frag = compile_expr(&parsed.root, fields, main_default_context())?.wrapped();
        columns.push(metric.name.clone());
        projections.push(projection_fragment(agg_frag, &metric.name)?);
    }

    let mut select = SqlFragment::raw("SELECT ");
    select.push(join_fragments(projections, ", "));
    Ok((select, columns))
}

/// 给单个投影表达式拼接 AS "逻辑列名" 别名（别名同样经双引号转义）。
fn projection_fragment(expr: SqlFragment, alias: &str) -> Result<SqlFragment, MetricQueryError> {
    let mut frag = expr;
    frag.push(SqlFragment::raw(format!(" AS {}", quote_ident(alias)?)));
    Ok(frag)
}

/// 生成最内层源表子查询 FROM (SELECT * FROM <source> [WHERE 模型强制过滤]) AS base：
/// trust.fixed_filters 与 policy.dataset_filters[当前主事实名] 统一并列 AND，置于最内层使请求过滤无法绕过。
pub(crate) fn build_from_fragment(
    model: &ModelFile,
    validated: &super::request::ValidatedQuery,
    fields: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let dataset = &fields.dataset;
    let mut from = SqlFragment::raw(format!(
        "FROM (SELECT * FROM {}",
        quote_source(&dataset.source)?
    ));

    let policy_filters = model
        .policy
        .as_ref()
        .and_then(|p| p.dataset_filters.get(&dataset.name))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut inner_filters: Vec<SqlFragment> = model
        .trust
        .fixed_filters
        .iter()
        .chain(policy_filters.iter())
        .map(|param| model_filter_fragment(param, fields))
        .collect::<Result<_, _>>()?;
    if let Some(w) = &validated.time_window {
        inner_filters.push(time_filter_fragment(w, fields)?);
    }
    if !inner_filters.is_empty() {
        from.push(SqlFragment::raw(" WHERE "));
        from.push(join_fragments(inner_filters, " AND "));
    }
    from.push(SqlFragment::raw(") AS base"));
    Ok(from)
}

/// 生成内层源表扫描的时间窗左闭右开比较片段（边界文本全部走 ? 参数绑定并显式按 TIMESTAMP 比较）。
fn time_filter_fragment(
    w: &super::time::TimeWindow,
    fields: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let mut start_part = fields.field_sql(0, w.time_field_index, None)?;
    start_part.push(SqlFragment::raw(" >= CAST("));
    start_part.push(SqlFragment::param(BoundValue::Text(w.start_bound.clone())));
    start_part.push(SqlFragment::raw(" AS TIMESTAMP)"));

    let mut end_part = fields.field_sql(0, w.time_field_index, None)?;
    end_part.push(SqlFragment::raw(" < CAST("));
    end_part.push(SqlFragment::param(BoundValue::Text(
        w.end_exclusive_bound.clone(),
    )));
    end_part.push(SqlFragment::raw(" AS TIMESTAMP)"));

    Ok(join_fragments(vec![start_part, end_part], " AND ").wrapped())
}

/// 生成外层请求级 WHERE 片段（多个请求过滤之间 AND 且各自括号包裹），只在外层收窄基础行集。
fn build_where_fragment(
    validated: &ValidatedQuery,
    fields: &mut FieldAstCache<'_>,
) -> Result<SqlFragment, MetricQueryError> {
    let mut parts = Vec::with_capacity(validated.filters.len());
    for filter in &validated.filters {
        let lhs = fields.field_sql(0, filter.field_ref.field_index, None)?;
        parts.push(filter_fragment(lhs, filter.op, &filter.value)?);
    }
    if parts.is_empty() {
        return Ok(SqlFragment::raw(""));
    }
    let mut where_frag = SqlFragment::raw("WHERE ");
    where_frag.push(join_fragments(parts, " AND "));
    Ok(where_frag)
}

/// 按外层请求维度数量生成 GROUP BY 1, 2, ... 位置分组；无维度时不加 GROUP BY（单行总计）。
pub(crate) fn build_group_fragment(validated: &ValidatedQuery) -> SqlFragment {
    if validated.dimensions.is_empty() {
        return SqlFragment::raw("");
    }
    let positions: Vec<String> = (1..=validated.dimensions.len())
        .map(|i| i.to_string())
        .collect();
    SqlFragment::raw(format!("GROUP BY {}", positions.join(", ")))
}

/// 生成确定性 ORDER BY 子句：显式 sort 键按 1-based 位置与方向排列并带 NULLS LAST，
/// 随后追加未显式排序的维度为 ASC NULLS LAST；sort 为空但有维度时按维度升序，保证同值顺序 100% 可复现。
pub(crate) fn build_order_fragment(validated: &ValidatedQuery) -> SqlFragment {
    let mut positions: Vec<String> = Vec::new();
    let mut used_dims = BTreeSet::new();
    for key in &validated.sort {
        positions.push(format!(
            "{} {} NULLS LAST",
            key.position,
            if key.descending { "DESC" } else { "ASC" }
        ));
        if key.position <= validated.dimensions.len() {
            used_dims.insert(key.position);
        }
    }
    for pos in 1..=validated.dimensions.len() {
        if !used_dims.contains(&pos) {
            positions.push(format!("{pos} ASC NULLS LAST"));
        }
    }
    if positions.is_empty() {
        SqlFragment::raw("")
    } else {
        SqlFragment::raw(format!("ORDER BY {}", positions.join(", ")))
    }
}

/// 校验单数据集指标查询请求（含 `time_range`/`time_field`）并编译为参数化 SQL。
///
/// 纯内存、零 IO，不执行或探测任何数据表；时间边界作为参数绑定到最内层源表 `WHERE` 中。
///
/// # Errors
///
/// - `E_INVALID_QUERY`、`E_NAME_NOT_FOUND`、`FIELD_NOT_EXPOSED`：参数、名称与开放权限错误。
/// - `E_NO_PATH`、`AMBIGUOUS_PATH`、`UNSUPPORTED_RELATION`、`POLICY_UNSUPPORTED`：一跳关联路径、基数/键列与维表行权限限制错误。
/// - `TIME_RANGE_INVALID`、`TIME_RANGE_REQUIRED`、`TIME_RANGE_EXCEEDS_LIMIT`、`TIME_FIELD_AMBIGUOUS`、`TIME_FIELD_REQUIRED`：时间窗与时间轴口径错误。
pub fn compile_metric_query(
    model: &ModelFile,
    request: &Value,
) -> Result<CompiledMetricQuery, MetricQueryError> {
    let validated = validate_query_params(model, request)?;
    compile_validated(model, &validated)
}

/// 使用已校验的查询参数组装参数化 SQL（编译入口与执行入口共用，保证产物完全一致）。
pub(crate) fn compile_validated(
    model: &ModelFile,
    validated: &ValidatedQuery,
) -> Result<CompiledMetricQuery, MetricQueryError> {
    if !validated.join_specs.is_empty() {
        return super::join_sql::build_dedup_validated(model, validated);
    }
    let dataset = model.datasets.first().ok_or_else(|| {
        MetricQueryError::invalid_query(
            Some("dataset".to_string()),
            "model must declare at least one dataset",
            serde_json::json!({"reason": "invalid_model"}),
        )
    })?;
    let mut fields = FieldAstCache::new(dataset, model);

    let (select_frag, columns) = build_select_fragment(validated, &mut fields)?;
    let from_frag = build_from_fragment(model, validated, &mut fields)?;
    let where_frag = build_where_fragment(validated, &mut fields)?;
    let group_frag = build_group_fragment(validated);
    let order_frag = build_order_fragment(validated);
    let limit_frag = SqlFragment {
        sql: "LIMIT ?".to_string(),
        params: vec![BoundValue::Int(validated.limit)],
    };

    let combined = join_fragments(
        vec![
            select_frag,
            from_frag,
            where_frag,
            group_frag,
            order_frag,
            limit_frag,
        ],
        " ",
    );
    Ok(CompiledMetricQuery {
        sql: combined.sql,
        params: combined.params,
        columns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::{DataType, parse_expression};

    #[test]
    fn expr_ast_compiles_with_literal_binding_and_parens() {
        let parsed = parse_expression(
            "SUM(pay_amount) FILTER (WHERE status IN ('paid', 'settled'))",
            ExpressionKind::MetricAggregate,
        )
        .unwrap();
        let dataset = DatasetDef {
            name: "orders".to_string(),
            source: "orders".to_string(),
            primary_key: vec!["id".to_string()],
            fields: vec![
                FieldDef {
                    name: "pay_amount".to_string(),
                    expression: "source.pay_cents / 100".to_string(),
                    datatype: DataType::Number,
                    exposed: true,
                },
                FieldDef {
                    name: "status".to_string(),
                    expression: "status".to_string(),
                    datatype: DataType::String,
                    exposed: true,
                },
            ],
            time_field: None,
            metrics: Vec::new(),
        };
        let model_ref = crate::semantic::ModelFile {
            name: "m".into(),
            description: String::new(),
            datasets: vec![dataset.clone()],
            relationships: Vec::new(),
            trust: Default::default(),
            policy: None,
        };
        let mut cache = FieldAstCache::new(&dataset, &model_ref);
        let frag = compile_expr(&parsed.root, &mut cache, main_default_context()).unwrap();
        assert!(frag.sql.contains("FILTER (WHERE"));
        assert!(frag.sql.contains("\"pay_cents\""));
        assert!(!frag.sql.contains("paid"));
        assert_eq!(
            frag.params,
            vec![
                BoundValue::Int(100),
                BoundValue::Text("paid".into()),
                BoundValue::Text("settled".into()),
            ]
        );
        assert_eq!(frag.sql.matches('?').count(), frag.params.len());
    }

    #[test]
    fn fragment_join_keeps_sql_and_params_in_lockstep() {
        let a = SqlFragment::param(BoundValue::Int(1));
        let b = SqlFragment::param(BoundValue::Text("x".into()));
        let joined = join_fragments(vec![a, b], " + ");
        assert_eq!(joined.sql, "? + ?");
        assert_eq!(
            joined.params,
            vec![BoundValue::Int(1), BoundValue::Text("x".into())]
        );
    }
}
