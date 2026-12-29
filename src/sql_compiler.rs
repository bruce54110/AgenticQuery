use crate::dsl::{FilterExpr, FilterLeaf, FilterOp, QueryDsl, SortOrder};
use crate::error::{ErrorCode, QueryError};
use crate::model::{BoundValue, CompiledQuery};

fn quote_ident(s: &str) -> Result<String, QueryError> {
    if s.is_empty() || s.contains('\0') || s.chars().count() > 128 {
        return Err(QueryError::new(
            ErrorCode::InvalidDsl,
            format!("invalid SQL identifier '{s}': must be 1..=128 chars and NUL-free"),
        ));
    }
    Ok(format!("\"{}\"", s.replace('"', "\"\"")))
}

fn like_pattern(raw: &str) -> String {
    let escaped = raw
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn json_to_bound(v: &serde_json::Value) -> Result<BoundValue, QueryError> {
    match v {
        serde_json::Value::String(s) => Ok(BoundValue::Text(s.clone())),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(BoundValue::UInt(u))
            } else if let Some(i) = n.as_i64() {
                Ok(BoundValue::Int(i))
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                Ok(BoundValue::Float(f))
            } else {
                Err(QueryError::new(
                    ErrorCode::InvalidDsl,
                    "filter number is out of supported range",
                ))
            }
        }
        _ => Err(QueryError::new(
            ErrorCode::InvalidDsl,
            "filter value must be a string or number scalar",
        )),
    }
}

fn compile_leaf(leaf: &FilterLeaf, params: &mut Vec<BoundValue>) -> Result<String, QueryError> {
    let col = quote_ident(&leaf.field)?;
    match leaf.op {
        FilterOp::Eq => push_one(leaf, &col, "=", params),
        FilterOp::Ne => push_one(leaf, &col, "<>", params),
        FilterOp::Gt => push_one(leaf, &col, ">", params),
        FilterOp::Gte => push_one(leaf, &col, ">=", params),
        FilterOp::Lt => push_one(leaf, &col, "<", params),
        FilterOp::Lte => push_one(leaf, &col, "<=", params),
        FilterOp::In => {
            let arr = leaf
                .value
                .as_ref()
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    QueryError::new(
                        ErrorCode::InvalidDsl,
                        "in filter requires non-empty array value",
                    )
                })?;
            let placeholders = vec!["?"; arr.len()].join(", ");
            for item in arr {
                params.push(json_to_bound(item)?);
            }
            Ok(format!("({col} IN ({placeholders}))"))
        }
        FilterOp::IsNull => Ok(format!("({col} IS NULL)")),
    }
}

fn push_one(
    leaf: &FilterLeaf,
    col: &str,
    op_sql: &str,
    params: &mut Vec<BoundValue>,
) -> Result<String, QueryError> {
    let val = leaf.value.as_ref().ok_or_else(|| {
        QueryError::new(ErrorCode::InvalidDsl, "comparison filter requires value")
    })?;
    params.push(json_to_bound(val)?);
    Ok(format!("({col} {op_sql} ?)"))
}

fn compile_filter(expr: &FilterExpr, params: &mut Vec<BoundValue>) -> Result<String, QueryError> {
    match expr {
        FilterExpr::And { and } => {
            let parts = and
                .iter()
                .map(|e| compile_filter(e, params))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("({})", parts.join(" AND ")))
        }
        FilterExpr::Or { or } => {
            let parts = or
                .iter()
                .map(|e| compile_filter(e, params))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("({})", parts.join(" OR ")))
        }
        FilterExpr::Leaf(leaf) => compile_leaf(leaf, params),
    }
}

/// Compile a validated `QueryDsl` into a parameterized SELECT query.
///
/// `qualified_idents` are identifier segments (e.g. `["ai_search_db", "articles"]` or `["articles"]`)
/// and are safely double-quote escaped.
pub fn compile_dsl_sql(
    dsl: &QueryDsl,
    qualified_idents: &[&str],
) -> Result<CompiledQuery, QueryError> {
    dsl.validate()?;
    if qualified_idents.is_empty() {
        return Err(QueryError::new(
            ErrorCode::InvalidArgument,
            "qualified_idents must contain at least one table identifier",
        ));
    }
    let table_ref = qualified_idents
        .iter()
        .map(|id| quote_ident(id))
        .collect::<Result<Vec<_>, _>>()?
        .join(".");

    let mut params = Vec::new();
    let mut where_parts = Vec::new();

    if let Some(m) = &dsl.match_clause
        && !m.query.is_empty()
    {
        let pattern = like_pattern(&m.query);
        let mut clauses = Vec::new();
        for field in &m.fields {
            clauses.push(format!("({} LIKE ? ESCAPE '\\')", quote_ident(field)?));
            params.push(BoundValue::Text(pattern.clone()));
        }
        where_parts.push(format!("({})", clauses.join(" OR ")));
    }

    if let Some(f) = &dsl.filter {
        where_parts.push(compile_filter(f, &mut params)?);
    }

    let where_sql = if where_parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", where_parts.join(" AND "))
    };

    let order_sql = if dsl.sort.is_empty() {
        String::new()
    } else {
        let mut items = Vec::new();
        for s in &dsl.sort {
            let dir = match s.order {
                SortOrder::Asc => "ASC",
                SortOrder::Desc => "DESC",
            };
            items.push(format!("{} {dir}", quote_ident(&s.field)?));
        }
        format!(" ORDER BY {}", items.join(", "))
    };

    let sql = format!(
        "SELECT * FROM {table_ref}{where_sql}{order_sql} LIMIT {} OFFSET {}",
        dsl.limit, dsl.offset
    );

    Ok(CompiledQuery { sql, params })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsl::parse_query_dsl;
    use crate::model::BoundValue;

    #[test]
    fn quote_table_idents_safely() {
        let dsl = parse_query_dsl(r#"{"from":"art\"icles"}"#).unwrap();
        let c = compile_dsl_sql(&dsl, &["ai_search_db", &dsl.from]).unwrap();
        assert!(
            c.sql
                .starts_with("SELECT * FROM \"ai_search_db\".\"art\"\"icles\""),
            "sql: {}",
            c.sql
        );
        assert!(c.sql.ends_with("LIMIT 10 OFFSET 0"));
        assert!(c.params.is_empty());
    }

    #[test]
    fn match_like_escapes_wildcards_and_or_brackets() {
        let dsl = parse_query_dsl(
            r#"{"from":"t","match":{"fields":["title","body"],"query":"50%_\\off"}}"#,
        )
        .unwrap();
        let c = compile_dsl_sql(&dsl, &["db", "t"]).unwrap();
        assert_eq!(
            c.sql,
            "SELECT * FROM \"db\".\"t\" WHERE ((\"title\" LIKE ? ESCAPE '\\') OR (\"body\" LIKE ? ESCAPE '\\')) LIMIT 10 OFFSET 0"
        );
        assert_eq!(
            c.params,
            vec![
                BoundValue::Text("%50\\%\\_\\\\off%".to_string()),
                BoundValue::Text("%50\\%\\_\\\\off%".to_string()),
            ]
        );
    }

    #[test]
    fn match_empty_query_skips_like() {
        let dsl =
            parse_query_dsl(r#"{"from":"t","match":{"fields":["title"],"query":""}}"#).unwrap();
        let c = compile_dsl_sql(&dsl, &["t"]).unwrap();
        assert_eq!(c.sql, "SELECT * FROM \"t\" LIMIT 10 OFFSET 0");
        assert!(c.params.is_empty());
    }

    #[test]
    fn filter_operators_and_nested_logic_param_order() {
        let json = r#"{
            "from": "t",
            "match": {"fields": ["title"], "query": "k"},
            "filter": {
                "and": [
                    {"field": "a", "op": "eq", "value": "x"},
                    {"field": "b", "op": "ne", "value": 2},
                    {"field": "c", "op": "gt", "value": 3},
                    {"field": "d", "op": "gte", "value": 4},
                    {"field": "e", "op": "lt", "value": 5},
                    {"field": "f", "op": "lte", "value": 6},
                    {"field": "g", "op": "in", "value": [1, 2, 3]},
                    {"field": "h", "op": "is_null"},
                    {"or": [{"field": "i", "op": "eq", "value": "p"}, {"field": "j", "op": "eq", "value": "q"}]}
                ]
            },
            "sort": [{"field": "id", "order": "desc"}, {"field": "name", "order": "asc"}],
            "limit": 7,
            "offset": 14
        }"#;
        let dsl = parse_query_dsl(json).unwrap();
        let c = compile_dsl_sql(&dsl, &["t"]).unwrap();
        assert!(c.sql.starts_with("SELECT * FROM \"t\" WHERE "));
        assert!(c.sql.contains("((\"title\" LIKE ? ESCAPE '\\'))"));
        assert!(c.sql.contains("\"g\" IN (?, ?, ?)"));
        assert!(c.sql.contains("\"h\" IS NULL"));
        assert!(c.sql.contains("(\"i\" = ?) OR (\"j\" = ?)"));
        assert!(
            c.sql
                .ends_with("ORDER BY \"id\" DESC, \"name\" ASC LIMIT 7 OFFSET 14")
        );
        assert_eq!(c.params.len(), 12, "params: {:?}", c.params);
        assert_eq!(c.params[0], BoundValue::Text("%k%".to_string()));
        assert_eq!(c.params[1], BoundValue::Text("x".to_string()));
        assert_eq!(c.params[2], BoundValue::UInt(2));
        assert_eq!(c.params[7], BoundValue::UInt(1));
        assert_eq!(c.params[10], BoundValue::Text("p".to_string()));
        assert_eq!(c.params.last(), Some(&BoundValue::Text("q".to_string())));
    }

    #[test]
    fn sort_only_without_where() {
        let dsl =
            parse_query_dsl(r#"{"from":"t","sort":[{"field":"id","order":"desc"}]}"#).unwrap();
        let c = compile_dsl_sql(&dsl, &["t"]).unwrap();
        assert_eq!(
            c.sql,
            "SELECT * FROM \"t\" ORDER BY \"id\" DESC LIMIT 10 OFFSET 0"
        );
    }

    #[test]
    fn rejects_invalid_programmatic_dsl() {
        let mut dsl = parse_query_dsl(r#"{"from":"t"}"#).unwrap();
        dsl.limit = 0;
        assert_eq!(
            compile_dsl_sql(&dsl, &["t"]).unwrap_err().code,
            crate::error::ErrorCode::InvalidDsl
        );
        assert!(compile_dsl_sql(&dsl, &[]).is_err());
    }
}
