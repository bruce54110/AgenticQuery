//! Core library for `AgenticQuery`: agent-friendly JSON query DSL, SQL compilation,
//! and in-process DuckDB (`mysql` extension) execution.

#![forbid(unsafe_code)]

pub mod cli;
pub mod config;
pub mod dsl;
pub mod engine;
pub mod error;
pub mod model;
pub mod query;
pub mod semantic;
pub mod sql_compiler;

pub(crate) mod datasource;
pub(crate) mod duck;
pub(crate) mod engine1;

pub use config::MySqlConnectionConfig;
pub use dsl::{
    FilterExpr, FilterOp, MatchClause, MatchOp, QueryDsl, SortItem, SortOrder, parse_query_dsl,
};
pub use error::{ErrorCode, QueryError};
pub use model::{BoundValue, CompiledQuery, ErrorBody, ErrorResponse, QueryResult};
pub use query::execute_query;
pub use sql_compiler::compile_dsl_sql;
