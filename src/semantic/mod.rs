//! 语义模型定义与受限口径表达式解析校验领域模块。

mod error;
mod expr;
mod model;
mod parser;
mod validate;

pub mod metric_query;

pub use error::{ModelSpecError, ModelSpecErrorCode};
pub use expr::{
    AggFunc, BinaryOp, ColumnNamespace, Expr, ExprSummary, ExpressionKind, ParsedExpression,
};
pub use model::{
    Additivity, Cardinality, DataType, DatasetDef, FieldDef, FilterOpKind, FilterParam,
    KeywordRule, MetricDef, ModelFile, ModelPolicy, RelationshipDef, TrustConfig,
};
pub use parser::parse_expression;
pub use validate::{parse_model, validate_model};
