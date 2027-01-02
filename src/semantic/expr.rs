use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 列引用的命名空间：逻辑字段或底层物理列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColumnNamespace {
    /// 指标表达式中的逻辑字段引用。
    Logical,
    /// 字段标量表达式裸列名或 `source.` 直接物理列引用。
    Physical,
}

/// 二元运算符。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOp {
    /// 加法。
    Add,
    /// 减法。
    Sub,
    /// 乘法。
    Mul,
    /// 除法。
    Div,
    /// 取模。
    Mod,
    /// 相等。
    Eq,
    /// 不等。
    Ne,
    /// 小于。
    Lt,
    /// 小于等于。
    Lte,
    /// 大于。
    Gt,
    /// 大于等于。
    Gte,
    /// 逻辑与。
    And,
    /// 逻辑或。
    Or,
}

/// 聚合函数类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AggFunc {
    /// 求和。
    Sum,
    /// 计数。
    Count,
    /// 平均。
    Avg,
    /// 最小值。
    Min,
    /// 最大值。
    Max,
}

/// 受限口径表达式的内部语法树节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    /// 列引用。
    Column {
        name: String,
        namespace: ColumnNamespace,
    },
    /// 数字字面量原文。
    Number { raw: String },
    /// 字符串字面量。
    Text(String),
    /// 布尔字面量。
    Bool(bool),
    /// NULL 字面量。
    Null,
    /// 一元负号。
    UnaryNeg(Box<Expr>),
    /// 逻辑非 NOT。
    Not(Box<Expr>),
    /// 二元运算。
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// IN / NOT IN 字面量列表。
    InList {
        expr: Box<Expr>,
        items: Vec<Expr>,
        negated: bool,
    },
    /// IS NULL / IS NOT NULL。
    IsNull { expr: Box<Expr>, negated: bool },
    /// 搜索式 CASE WHEN。
    CaseWhen {
        arms: Vec<(Expr, Expr)>,
        else_expr: Option<Box<Expr>>,
    },
    /// COALESCE(a, b)。
    Coalesce(Box<Expr>, Box<Expr>),
    /// NULLIF(a, b)。
    NullIf(Box<Expr>, Box<Expr>),
    /// 聚合调用（含可选 FILTER）。
    Agg {
        func: AggFunc,
        arg: Option<Box<Expr>>,
        distinct: bool,
        filter: Option<Box<Expr>>,
    },
}

/// 表达式用途（字段标量或指标聚合）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpressionKind {
    /// 字段标量表达式（禁止包含聚合）。
    FieldScalar,
    /// 指标聚合表达式（必须包含聚合）。
    MetricAggregate,
}

/// 表达式引用与聚合统计摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExprSummary {
    /// 引用的逻辑字段名集合。
    pub logical_fields: BTreeSet<String>,
    /// 引用的直接物理列名集合。
    pub physical_columns: BTreeSet<String>,
    /// 是否包含聚合函数。
    pub has_aggregate: bool,
    /// 聚合函数调用节点总数。
    pub aggregate_count: usize,
}

impl ExprSummary {
    /// 从表达式语法树收集引用与聚合摘要（迭代遍历，不占用调用栈）。
    pub fn from_expr(expr: &Expr) -> Self {
        let mut summary = Self::default();
        let mut stack = vec![expr];
        while let Some(node) = stack.pop() {
            match node {
                Expr::Column { name, namespace } => match namespace {
                    ColumnNamespace::Logical => {
                        summary.logical_fields.insert(name.clone());
                    }
                    ColumnNamespace::Physical => {
                        summary.physical_columns.insert(name.clone());
                    }
                },
                Expr::UnaryNeg(child) | Expr::Not(child) | Expr::IsNull { expr: child, .. } => {
                    stack.push(child);
                }
                Expr::Binary { left, right, .. }
                | Expr::Coalesce(left, right)
                | Expr::NullIf(left, right) => {
                    stack.push(left);
                    stack.push(right);
                }
                Expr::InList {
                    expr: inner, items, ..
                } => {
                    stack.push(inner);
                    stack.extend(items.iter());
                }
                Expr::CaseWhen { arms, else_expr } => {
                    if let Some(els) = else_expr {
                        stack.push(els);
                    }
                    for (cond, val) in arms {
                        stack.push(cond);
                        stack.push(val);
                    }
                }
                Expr::Agg { arg, filter, .. } => {
                    summary.has_aggregate = true;
                    summary.aggregate_count += 1;
                    if let Some(a) = arg {
                        stack.push(a);
                    }
                    if let Some(f) = filter {
                        stack.push(f);
                    }
                }
                Expr::Number { .. } | Expr::Text(_) | Expr::Bool(_) | Expr::Null => {}
            }
        }
        summary
    }
}

/// 表达式解析成功后的输出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedExpression {
    /// 根语法树节点。
    pub root: Expr,
    /// 引用与聚合摘要。
    pub summary: ExprSummary,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_collects_logical_and_physical_refs() {
        let expr = Expr::Agg {
            func: AggFunc::Sum,
            arg: Some(Box::new(Expr::Column {
                name: "amount".into(),
                namespace: ColumnNamespace::Logical,
            })),
            distinct: false,
            filter: Some(Box::new(Expr::Binary {
                op: BinaryOp::Eq,
                left: Box::new(Expr::Column {
                    name: "raw_flag".into(),
                    namespace: ColumnNamespace::Physical,
                }),
                right: Box::new(Expr::Bool(true)),
            })),
        };
        let s = ExprSummary::from_expr(&expr);
        assert!(s.has_aggregate);
        assert_eq!(s.aggregate_count, 1);
        assert!(s.logical_fields.contains("amount"));
        assert!(s.physical_columns.contains("raw_flag"));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckType {
    Number,
    String,
    Bool,
    Timestamp,
    Null,
    UnknownScalar,
}

impl CheckType {
    fn label(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::String => "string",
            Self::Bool => "boolean",
            Self::Timestamp => "timestamp",
            Self::Null => "null",
            Self::UnknownScalar => "unknown_scalar",
        }
    }

    fn is_numeric_operand(self) -> bool {
        matches!(self, Self::Number | Self::Null | Self::UnknownScalar)
    }

    fn is_bool_operand(self) -> bool {
        matches!(self, Self::Bool | Self::Null | Self::UnknownScalar)
    }
}

fn type_from_datatype(dt: super::model::DataType) -> CheckType {
    match dt {
        super::model::DataType::Number | super::model::DataType::Decimal => CheckType::Number,
        super::model::DataType::String => CheckType::String,
        super::model::DataType::Boolean => CheckType::Bool,
        super::model::DataType::Timestamp => CheckType::Timestamp,
    }
}

fn types_compatible(a: CheckType, b: CheckType) -> bool {
    a == b
        || matches!(a, CheckType::Null | CheckType::UnknownScalar)
        || matches!(b, CheckType::Null | CheckType::UnknownScalar)
}

fn contains_agg(node: &Expr) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n {
            Expr::Agg { .. } => return true,
            Expr::UnaryNeg(c) | Expr::Not(c) | Expr::IsNull { expr: c, .. } => stack.push(c),
            Expr::Binary { left, right, .. }
            | Expr::Coalesce(left, right)
            | Expr::NullIf(left, right) => {
                stack.push(left);
                stack.push(right);
            }
            Expr::InList {
                expr: inner, items, ..
            } => {
                stack.push(inner);
                stack.extend(items.iter());
            }
            Expr::CaseWhen { arms, else_expr } => {
                for (c, v) in arms {
                    stack.push(c);
                    stack.push(v);
                }
                if let Some(e) = else_expr {
                    stack.push(e);
                }
            }
            _ => {}
        }
    }
    false
}

fn infer_type(
    expr: &Expr,
    logical_types: &std::collections::BTreeMap<&str, super::model::DataType>,
) -> Result<CheckType, String> {
    match expr {
        Expr::Number { .. } => Ok(CheckType::Number),
        Expr::Text(_) => Ok(CheckType::String),
        Expr::Bool(_) => Ok(CheckType::Bool),
        Expr::Null => Ok(CheckType::Null),
        Expr::Column {
            name,
            namespace: ColumnNamespace::Logical,
        } => logical_types
            .get(name.as_str())
            .map(|dt| type_from_datatype(*dt))
            .ok_or_else(|| format!("undeclared logical field `{name}`")),
        Expr::Column {
            namespace: ColumnNamespace::Physical,
            ..
        } => Ok(CheckType::UnknownScalar),
        Expr::UnaryNeg(inner) => {
            let t = infer_type(inner, logical_types)?;
            if t.is_numeric_operand() {
                Ok(if t == CheckType::UnknownScalar {
                    CheckType::UnknownScalar
                } else {
                    CheckType::Number
                })
            } else {
                Err(format!("unary minus expects number, got {}", t.label()))
            }
        }
        Expr::Not(inner) => {
            let t = infer_type(inner, logical_types)?;
            if t.is_bool_operand() {
                Ok(CheckType::Bool)
            } else {
                Err(format!("NOT expects boolean, got {}", t.label()))
            }
        }
        Expr::Binary { op, left, right } => {
            let l = infer_type(left, logical_types)?;
            let r = infer_type(right, logical_types)?;
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                    if l.is_numeric_operand() && r.is_numeric_operand() {
                        if l == CheckType::UnknownScalar || r == CheckType::UnknownScalar {
                            Ok(CheckType::UnknownScalar)
                        } else {
                            Ok(CheckType::Number)
                        }
                    } else {
                        Err(format!(
                            "arithmetic expects numbers, got {} and {}",
                            l.label(),
                            r.label()
                        ))
                    }
                }
                BinaryOp::And | BinaryOp::Or => {
                    if l.is_bool_operand() && r.is_bool_operand() {
                        Ok(CheckType::Bool)
                    } else {
                        Err(format!(
                            "logical operator expects booleans, got {} and {}",
                            l.label(),
                            r.label()
                        ))
                    }
                }
                _ => {
                    if types_compatible(l, r) {
                        Ok(CheckType::Bool)
                    } else {
                        Err(format!(
                            "comparison types incompatible: {} vs {}",
                            l.label(),
                            r.label()
                        ))
                    }
                }
            }
        }
        Expr::InList {
            expr: inner, items, ..
        } => {
            let lhs = infer_type(inner, logical_types)?;
            for item in items {
                let it = infer_type(item, logical_types)?;
                if !types_compatible(lhs, it) {
                    return Err(format!(
                        "IN element type {} incompatible with {}",
                        it.label(),
                        lhs.label()
                    ));
                }
            }
            Ok(CheckType::Bool)
        }
        Expr::IsNull { .. } => Ok(CheckType::Bool),
        Expr::Coalesce(a, b) | Expr::NullIf(a, b) => {
            let ta = infer_type(a, logical_types)?;
            let tb = infer_type(b, logical_types)?;
            if !types_compatible(ta, tb) {
                return Err(format!(
                    "function argument types incompatible: {} and {}",
                    ta.label(),
                    tb.label()
                ));
            }
            Ok(merge_two_types(ta, tb))
        }
        Expr::CaseWhen { arms, else_expr } => {
            let mut result_types = Vec::new();
            for (cond, val) in arms {
                ensure_condition(cond, logical_types)?;
                result_types.push(infer_type(val, logical_types)?);
            }
            if let Some(e) = else_expr {
                result_types.push(infer_type(e, logical_types)?);
            }
            let mut merged: Option<CheckType> = None;
            for t in result_types {
                if matches!(t, CheckType::Null | CheckType::UnknownScalar) {
                    continue;
                }
                merged = Some(match merged {
                    None => t,
                    Some(prev) if types_compatible(prev, t) => {
                        if prev == CheckType::Number {
                            CheckType::Number
                        } else {
                            prev
                        }
                    }
                    Some(prev) => {
                        return Err(format!(
                            "CASE branch types incompatible: {} vs {}",
                            prev.label(),
                            t.label()
                        ));
                    }
                });
            }
            Ok(merged.unwrap_or(CheckType::UnknownScalar))
        }
        Expr::Agg {
            func, arg, filter, ..
        } => {
            if let Some(f) = filter {
                ensure_condition(f, logical_types)?;
            }
            let t = match arg {
                Some(a) => {
                    if contains_agg(a) {
                        return Err(
                            "nested aggregate inside aggregate argument is not allowed".to_string()
                        );
                    }
                    infer_type(a, logical_types)?
                }
                None => {
                    if *func != AggFunc::Count {
                        return Err("only COUNT allows `*` without argument".to_string());
                    }
                    CheckType::UnknownScalar
                }
            };
            match func {
                AggFunc::Sum | AggFunc::Avg => {
                    if !t.is_numeric_operand() {
                        return Err(format!(
                            "{:?} expects numeric argument, got {}",
                            func,
                            t.label()
                        ));
                    }
                    Ok(CheckType::Number)
                }
                AggFunc::Min | AggFunc::Max => {
                    if matches!(
                        t,
                        CheckType::Number
                            | CheckType::String
                            | CheckType::Timestamp
                            | CheckType::UnknownScalar
                    ) {
                        Ok(t)
                    } else {
                        Err(format!(
                            "{:?} expects number/string/timestamp argument, got {}",
                            func,
                            t.label()
                        ))
                    }
                }
                AggFunc::Count => Ok(CheckType::Number),
            }
        }
    }
}

fn merge_two_types(a: CheckType, b: CheckType) -> CheckType {
    match (a, b) {
        (CheckType::Null, x) => x,
        (x, CheckType::Null) => x,
        (CheckType::UnknownScalar, x) => x,
        (x, CheckType::UnknownScalar) => x,
        (x, _) => x,
    }
}

fn ensure_condition(
    cond: &Expr,
    logical_types: &std::collections::BTreeMap<&str, super::model::DataType>,
) -> Result<(), String> {
    let root_is_bool_form = matches!(
        cond,
        Expr::Binary {
            op: BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Lte
                | BinaryOp::Gt
                | BinaryOp::Gte
                | BinaryOp::And
                | BinaryOp::Or,
            ..
        } | Expr::InList { .. }
            | Expr::IsNull { .. }
            | Expr::Not(_)
            | Expr::Bool(_)
            | Expr::Column {
                namespace: ColumnNamespace::Logical,
                ..
            }
    );
    if !root_is_bool_form {
        return Err("FILTER/WHEN condition must be a boolean predicate".to_string());
    }
    match infer_type(cond, logical_types)? {
        CheckType::Bool => Ok(()),
        t => Err(format!("condition must be boolean, got {}", t.label())),
    }
}

pub(crate) fn check_expression_types(
    expr: &Expr,
    dataset: &super::model::DatasetDef,
) -> Result<(), super::error::ModelSpecError> {
    let logical_types: std::collections::BTreeMap<&str, super::model::DataType> = dataset
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.datatype))
        .collect();
    match infer_type(expr, &logical_types) {
        Ok(_) => Ok(()),
        Err(reason) => Err(super::error::ModelSpecError::invalid_config(
            format!("expression static type mismatch: {reason}"),
            None,
            serde_json::json!({ "type_error": reason }),
        )),
    }
}

#[cfg(test)]
mod type_tests {
    use super::*;
    use crate::semantic::model::{DataType, DatasetDef, FieldDef};

    fn ds() -> DatasetDef {
        let fields = vec![
            ("id", DataType::String),
            ("num", DataType::Number),
            ("dec", DataType::Decimal),
            ("txt", DataType::String),
            ("flag", DataType::Boolean),
            ("ts", DataType::Timestamp),
        ]
        .into_iter()
        .map(|(name, dt)| FieldDef {
            name: name.to_string(),
            expression: name.to_string(),
            datatype: dt,
            exposed: true,
        })
        .collect();
        DatasetDef {
            name: "d".into(),
            source: "d".into(),
            primary_key: vec!["id".into()],
            fields,
            time_field: None,
            metrics: vec![],
        }
    }

    fn col(name: &str, ns: ColumnNamespace) -> Expr {
        Expr::Column {
            name: name.to_string(),
            namespace: ns,
        }
    }

    fn agg(func: AggFunc, arg: Expr, filter: Option<Expr>) -> Expr {
        Expr::Agg {
            func,
            arg: Some(Box::new(arg)),
            distinct: false,
            filter: filter.map(Box::new),
        }
    }

    #[test]
    fn numeric_and_minmax_rules() {
        let d = ds();
        assert!(
            check_expression_types(
                &agg(AggFunc::Sum, col("num", ColumnNamespace::Logical), None),
                &d
            )
            .is_ok()
        );
        assert!(
            check_expression_types(
                &agg(AggFunc::Avg, col("dec", ColumnNamespace::Logical), None),
                &d
            )
            .is_ok()
        );
        assert!(
            check_expression_types(
                &agg(AggFunc::Min, col("txt", ColumnNamespace::Logical), None),
                &d
            )
            .is_ok()
        );
        assert!(
            check_expression_types(
                &agg(AggFunc::Max, col("ts", ColumnNamespace::Logical), None),
                &d
            )
            .is_ok()
        );
        assert!(
            check_expression_types(
                &agg(AggFunc::Count, col("txt", ColumnNamespace::Logical), None),
                &d
            )
            .is_ok()
        );

        for bad in [
            agg(AggFunc::Sum, col("txt", ColumnNamespace::Logical), None),
            agg(AggFunc::Avg, col("flag", ColumnNamespace::Logical), None),
            agg(AggFunc::Min, col("flag", ColumnNamespace::Logical), None),
        ] {
            assert!(check_expression_types(&bad, &d).is_err());
        }
    }

    #[test]
    fn filter_condition_and_arithmetic_rules() {
        let d = ds();
        let ok_filter = agg(
            AggFunc::Sum,
            col("num", ColumnNamespace::Logical),
            Some(Expr::Binary {
                op: BinaryOp::And,
                left: Box::new(Expr::Binary {
                    op: BinaryOp::Gte,
                    left: Box::new(col("dec", ColumnNamespace::Logical)),
                    right: Box::new(Expr::Number { raw: "1".into() }),
                }),
                right: Box::new(Expr::Bool(true)),
            }),
        );
        assert!(check_expression_types(&ok_filter, &d).is_ok());

        let bool_col_filter = agg(
            AggFunc::Sum,
            col("num", ColumnNamespace::Logical),
            Some(col("flag", ColumnNamespace::Logical)),
        );
        assert!(check_expression_types(&bool_col_filter, &d).is_ok());

        for bad_filter in [
            Expr::Number { raw: "1".into() },
            col("num", ColumnNamespace::Logical),
            Expr::Binary {
                op: BinaryOp::Add,
                left: Box::new(col("num", ColumnNamespace::Logical)),
                right: Box::new(Expr::Number { raw: "1".into() }),
            },
        ] {
            assert!(
                check_expression_types(
                    &agg(
                        AggFunc::Sum,
                        col("num", ColumnNamespace::Logical),
                        Some(bad_filter)
                    ),
                    &d
                )
                .is_err()
            );
        }

        let str_math = Expr::Binary {
            op: BinaryOp::Sub,
            left: Box::new(col("txt", ColumnNamespace::Logical)),
            right: Box::new(Expr::Number { raw: "1".into() }),
        };
        assert!(check_expression_types(&str_math, &d).is_err());
    }

    #[test]
    fn null_and_unknown_scalar_and_case_rules() {
        let d = ds();
        let eq_null = Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(col("txt", ColumnNamespace::Logical)),
            right: Box::new(Expr::Null),
        };
        assert!(check_expression_types(&eq_null, &d).is_ok());

        let unknown_count = agg(
            AggFunc::Count,
            col("any_col", ColumnNamespace::Physical),
            None,
        );
        assert!(check_expression_types(&unknown_count, &d).is_ok());
        let unknown_sum = agg(
            AggFunc::Sum,
            col("any_col", ColumnNamespace::Physical),
            None,
        );
        assert!(check_expression_types(&unknown_sum, &d).is_ok());

        let case_ok = Expr::CaseWhen {
            arms: vec![(Expr::Bool(true), Expr::Number { raw: "1".into() })],
            else_expr: Some(Box::new(Expr::Null)),
        };
        assert!(check_expression_types(&case_ok, &d).is_ok());
        let case_bad = Expr::CaseWhen {
            arms: vec![(Expr::Bool(true), Expr::Text("x".into()))],
            else_expr: Some(Box::new(Expr::Number { raw: "0".into() })),
        };
        assert!(check_expression_types(&case_bad, &d).is_err());

        let mix_num_dec = Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(col("num", ColumnNamespace::Logical)),
            right: Box::new(col("dec", ColumnNamespace::Logical)),
        };
        assert!(check_expression_types(&agg(AggFunc::Sum, mix_num_dec, None), &d).is_ok());
    }
}
