use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ErrorCode, QueryError};

fn default_limit() -> u32 {
    10
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MatchOp {
    #[serde(rename = "contains")]
    #[default]
    Contains,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Keyword literal substring match clause (`op` is `contains`).
pub struct MatchClause {
    pub fields: Vec<String>,
    pub query: String,
    #[serde(default)]
    pub op: MatchOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterOp {
    #[serde(rename = "eq")]
    Eq,
    #[serde(rename = "ne")]
    Ne,
    #[serde(rename = "gt")]
    Gt,
    #[serde(rename = "gte")]
    Gte,
    #[serde(rename = "lt")]
    Lt,
    #[serde(rename = "lte")]
    Lte,
    #[serde(rename = "in")]
    In,
    #[serde(rename = "is_null")]
    IsNull,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Filter leaf with column `field`, operator `op` and optional `value`.
pub struct FilterLeaf {
    pub field: String,
    pub op: FilterOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
/// Recursive boolean filter tree supporting `and` / `or` nodes and leaf conditions.
pub enum FilterExpr {
    And { and: Vec<FilterExpr> },
    Or { or: Vec<FilterExpr> },
    Leaf(FilterLeaf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    #[serde(rename = "asc")]
    #[default]
    Asc,
    #[serde(rename = "desc")]
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Explicit sort key and direction (`asc` or `desc`).
pub struct SortItem {
    pub field: String,
    #[serde(default)]
    pub order: SortOrder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Root node of the self-designed JSON query DSL.
///
/// Unknown fields are rejected (`deny_unknown_fields`) so typos never silently drop filters.
pub struct QueryDsl {
    pub from: String,
    #[serde(rename = "match", default, skip_serializing_if = "Option::is_none")]
    pub match_clause: Option<MatchClause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<FilterExpr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<SortItem>,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u64,
}

struct ValidateState {
    nodes: usize,
}

fn invalid(msg: String) -> QueryError {
    QueryError::new(ErrorCode::InvalidDsl, msg)
}

fn as_obj<'a>(v: &'a Value, path: &str) -> Result<&'a Map<String, Value>, QueryError> {
    v.as_object()
        .ok_or_else(|| invalid(format!("{path}: expected JSON object")))
}

fn check_keys(obj: &Map<String, Value>, allowed: &[&str], path: &str) -> Result<(), QueryError> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(invalid(format!(
                "{path}.{k}: unknown field '{k}' (allowed: {})",
                allowed.join(", ")
            )));
        }
    }
    Ok(())
}

fn check_ident(v: Option<&Value>, path: &str) -> Result<(), QueryError> {
    match v.and_then(Value::as_str) {
        Some(s) if !s.is_empty() && s.chars().count() <= 128 && !s.contains('\0') => Ok(()),
        _ => Err(invalid(format!(
            "{path}: expected non-empty string (<= 128 chars, no NUL)"
        ))),
    }
}

fn validate_filter_node(
    v: &Value,
    path: &str,
    depth: usize,
    state: &mut ValidateState,
) -> Result<(), QueryError> {
    if depth > 8 {
        return Err(invalid(format!(
            "{path}: filter nesting depth {depth} exceeds maximum 8"
        )));
    }
    state.nodes += 1;
    if state.nodes > 64 {
        return Err(invalid(format!(
            "{path}: total filter node count exceeds maximum 64"
        )));
    }

    let obj = as_obj(v, path)?;
    if obj.contains_key("and") || obj.contains_key("or") {
        let logic_key = if obj.contains_key("and") { "and" } else { "or" };
        check_keys(obj, &[logic_key], path)?;
        let arr = obj[logic_key]
            .as_array()
            .ok_or_else(|| invalid(format!("{path}.{logic_key}: expected non-empty array")))?;
        if arr.is_empty() || arr.len() > 64 {
            return Err(invalid(format!(
                "{path}.{logic_key}: array length must be in 1..=64"
            )));
        }
        for (i, child) in arr.iter().enumerate() {
            validate_filter_node(child, &format!("{path}.{logic_key}[{i}]"), depth + 1, state)?;
        }
        return Ok(());
    }

    check_keys(obj, &["field", "op", "value"], path)?;
    check_ident(obj.get("field"), &format!("{path}.field"))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("{path}.op: expected string operator")))?;

    match op {
        "eq" | "ne" | "gt" | "gte" | "lt" | "lte" => {
            let val = obj
                .get("value")
                .ok_or_else(|| invalid(format!("{path}.value: missing required field 'value'")))?;
            if !val.is_string() && !val.is_number() {
                return Err(invalid(format!(
                    "{path}.value: expected string or number scalar for op '{op}'"
                )));
            }
        }
        "in" => {
            let val = obj.get("value").ok_or_else(|| {
                invalid(format!(
                    "{path}.value: missing required field 'value' for op 'in'"
                ))
            })?;
            let arr = val.as_array().ok_or_else(|| {
                invalid(format!(
                    "{path}.value: expected non-empty array for op 'in'"
                ))
            })?;
            if arr.is_empty() || arr.len() > 500 {
                return Err(invalid(format!(
                    "{path}.value: 'in' array length must be in 1..=500"
                )));
            }
            let first_is_str = arr[0].is_string();
            if !first_is_str && !arr[0].is_number() {
                return Err(invalid(format!(
                    "{path}.value: 'in' array items must be strings or numbers"
                )));
            }
            for item in arr {
                let same = if first_is_str {
                    item.is_string()
                } else {
                    item.is_number()
                };
                if !same {
                    return Err(invalid(format!(
                        "{path}.value: 'in' array items must have uniform type (all strings or all numbers)"
                    )));
                }
            }
        }
        "is_null" => {
            if let Some(val) = obj.get("value")
                && !val.is_null()
            {
                return Err(invalid(format!(
                    "{path}.value: 'is_null' only accepts omitted or null 'value'"
                )));
            }
        }
        other => {
            return Err(invalid(format!(
                "{path}.op: unknown operator '{other}' (allowed: eq, ne, gt, gte, lt, lte, in, is_null)"
            )));
        }
    }
    Ok(())
}

fn validate_dsl_value(root: &Value) -> Result<(), QueryError> {
    let obj = as_obj(root, "$")?;
    check_keys(
        obj,
        &["from", "match", "filter", "sort", "limit", "offset"],
        "$",
    )?;
    check_ident(obj.get("from"), "$.from")?;

    if let Some(m) = obj.get("match").filter(|v| !v.is_null()) {
        let m_obj = as_obj(m, "$.match")?;
        check_keys(m_obj, &["fields", "query", "op"], "$.match")?;
        let fields = m_obj
            .get("fields")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                invalid("$.match.fields: expected array of 1..=20 column names".into())
            })?;
        if fields.is_empty() || fields.len() > 20 {
            return Err(invalid("$.match.fields: length must be in 1..=20".into()));
        }
        for (i, f) in fields.iter().enumerate() {
            check_ident(Some(f), &format!("$.match.fields[{i}]"))?;
        }
        let q = m_obj
            .get("query")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("$.match.query: expected string".into()))?;
        if q.chars().count() > 4096 {
            return Err(invalid(
                "$.match.query: must be at most 4096 characters".into(),
            ));
        }
        if let Some(op) = m_obj.get("op")
            && op.as_str() != Some("contains")
        {
            return Err(invalid("$.match.op: only 'contains' is supported".into()));
        }
    }

    if let Some(f) = obj.get("filter").filter(|v| !v.is_null()) {
        let mut state = ValidateState { nodes: 0 };
        validate_filter_node(f, "$.filter", 1, &mut state)?;
    }

    if let Some(sort) = obj.get("sort").filter(|v| !v.is_null()) {
        let arr = sort
            .as_array()
            .ok_or_else(|| invalid("$.sort: expected array".into()))?;
        if arr.len() > 5 {
            return Err(invalid("$.sort: maximum 5 sort items allowed".into()));
        }
        for (i, item) in arr.iter().enumerate() {
            let p = format!("$.sort[{i}]");
            let s_obj = as_obj(item, &p)?;
            check_keys(s_obj, &["field", "order"], &p)?;
            check_ident(s_obj.get("field"), &format!("{p}.field"))?;
            if let Some(order) = s_obj.get("order")
                && !matches!(order.as_str(), Some("asc" | "desc"))
            {
                return Err(invalid(format!("{p}.order: expected 'asc' or 'desc'")));
            }
        }
    }

    if let Some(limit) = obj.get("limit") {
        let ok = limit
            .as_u64()
            .map(|n| (1..=100).contains(&n))
            .unwrap_or(false);
        if !ok {
            return Err(invalid("$.limit: expected integer in 1..=100".into()));
        }
    }
    if let Some(offset) = obj.get("offset") {
        let ok = offset.as_u64().map(|n| n <= 100_000).unwrap_or(false);
        if !ok {
            return Err(invalid("$.offset: expected integer in 0..=100000".into()));
        }
    }
    Ok(())
}

impl QueryDsl {
    /// Validate schema semantics and runtime limits (depth, node count, ranges).
    pub fn validate(&self) -> Result<(), QueryError> {
        let value = serde_json::to_value(self)
            .map_err(|e| invalid(format!("$: failed to serialize QueryDsl: {e}")))?;
        validate_dsl_value(&value)
    }
}

/// Parse and strictly validate a JSON query DSL string, returning field-path errors as `INVALID_DSL`.
pub fn parse_query_dsl(json: &str) -> Result<QueryDsl, QueryError> {
    let value: Value =
        serde_json::from_str(json).map_err(|e| invalid(format!("$: invalid JSON: {e}")))?;
    validate_dsl_value(&value)?;
    let dsl: QueryDsl = serde_json::from_value(value)
        .map_err(|e| invalid(format!("$: invalid DSL structure: {e}")))?;
    dsl.validate()?;
    Ok(dsl)
}

/// Return the embedded Draft 2020-12 JSON Schema for `QueryDsl`.
pub fn dsl_schema() -> &'static str {
    include_str!("../schemas/query-dsl.schema.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn minimal_dsl_defaults() {
        let dsl = parse_query_dsl(r#"{"from":"articles"}"#).unwrap();
        assert_eq!(dsl.from, "articles");
        assert_eq!(dsl.limit, 10);
        assert_eq!(dsl.offset, 0);
        assert!(dsl.match_clause.is_none());
        assert!(dsl.filter.is_none());
        assert!(dsl.sort.is_empty());
        assert!(dsl.validate().is_ok());
    }

    #[test]
    fn full_valid_dsl_and_optional_defaults() {
        let json = r#"{
            "from": "articles",
            "match": { "fields": ["title", "body"], "query": "rust" },
            "filter": {
                "and": [
                    { "field": "status", "op": "in", "value": ["published", "draft"] },
                    { "or": [
                        { "field": "id", "op": "gte", "value": 10 },
                        { "field": "deleted_at", "op": "is_null" }
                    ] },
                    { "field": "score", "op": "ne", "value": 0.5 },
                    { "field": "v", "op": "is_null", "value": null }
                ]
            },
            "sort": [ { "field": "id" }, { "field": "title", "order": "desc" } ],
            "limit": 5,
            "offset": 20
        }"#;
        let dsl = parse_query_dsl(json).unwrap();
        let m = dsl.match_clause.unwrap();
        assert_eq!(m.op, MatchOp::Contains);
        assert_eq!(dsl.sort[0].order, SortOrder::Asc);
        assert_eq!(dsl.sort[1].order, SortOrder::Desc);
        assert_eq!(dsl.limit, 5);
        assert_eq!(dsl.offset, 20);
    }

    #[test]
    fn invalid_dsl_cases_return_invalid_dsl_with_path_hint() {
        let cases = [
            (r#"{"from":"a","filters":[]}"#, "filters"),
            (r#"{"from":"a","table":"b"}"#, "table"),
            (r#"{"from":"a","where":{}}"#, "where"),
            (r#"{"from":""}"#, "from"),
            (
                r#"{"from":"a","match":{"fields":[],"query":"x"}}"#,
                "fields",
            ),
            (
                r#"{"from":"a","match":{"fields":["a"],"query":"x","op":"fuzzy"}}"#,
                "op",
            ),
            (
                r#"{"from":"a","match":{"fields":["a"],"query":"x","bad":1}}"#,
                "bad",
            ),
            (
                r#"{"from":"a","filter":{"and":[{"field":"a","op":"eq","value":1}],"field":"x"}}"#,
                "filter",
            ),
            (r#"{"from":"a","filter":{"and":[]}}"#, "and"),
            (r#"{"from":"a","filter":{"or":[]}}"#, "or"),
            (
                r#"{"from":"a","filter":{"field":"a","op":"eq","value":null}}"#,
                "value",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"eq","value":true}}"#,
                "value",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"eq","value":{}}}"#,
                "value",
            ),
            (r#"{"from":"a","filter":{"field":"a","op":"eq"}}"#, "value"),
            (
                r#"{"from":"a","filter":{"field":"a","op":"eq","value":1,"extra":2}}"#,
                "extra",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"in","value":[]}}"#,
                "value",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"in","value":["a",1]}}"#,
                "value",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"is_null","value":"x"}}"#,
                "value",
            ),
            (
                r#"{"from":"a","filter":{"field":"a","op":"nope","value":1}}"#,
                "op",
            ),
            (r#"{"from":"a","limit":0}"#, "limit"),
            (r#"{"from":"a","limit":101}"#, "limit"),
            (r#"{"from":"a","limit":1.5}"#, "limit"),
            (r#"{"from":"a","offset":100001}"#, "offset"),
            (
                r#"{"from":"a","sort":[{"field":"a"},{"field":"b"},{"field":"c"},{"field":"d"},{"field":"e"},{"field":"f"}]}"#,
                "sort",
            ),
            (
                r#"{"from":"a","sort":[{"field":"a","order":"up"}]}"#,
                "order",
            ),
            (r#"{"from":"a","sort":[{"field":"a","x":1}]}"#, "x"),
            ("not json", "$"),
        ];
        for (json, hint) in cases {
            let err = parse_query_dsl(json).expect_err(json);
            assert_eq!(
                err.code,
                ErrorCode::InvalidDsl,
                "case: {json}, err: {err:?}"
            );
            assert!(
                err.message.contains(hint),
                "expected hint {hint} in {} for {json}",
                err.message
            );
            assert!(!err.retryable);
            assert_eq!(err.exit_code(), 2);
        }
        let long_table = format!("\"{}\"", "a".repeat(129));
        assert_eq!(
            parse_query_dsl(&format!("{{\"from\":{long_table}}}"))
                .unwrap_err()
                .code,
            ErrorCode::InvalidDsl
        );
        let fields_json = serde_json::json!({"from":"a","match":{"fields":(1..=21).map(|i| format!("c{i}")).collect::<Vec<_>>(),"query":"x"}}).to_string();
        assert_eq!(
            parse_query_dsl(&fields_json).unwrap_err().code,
            ErrorCode::InvalidDsl
        );
        let big_q =
            serde_json::json!({"from":"a","match":{"fields":["t"],"query":"x".repeat(4097)}})
                .to_string();
        assert_eq!(
            parse_query_dsl(&big_q).unwrap_err().code,
            ErrorCode::InvalidDsl
        );
        let big_in = serde_json::json!({"from":"a","filter":{"field":"t","op":"in","value":(0..501).collect::<Vec<i32>>()}}).to_string();
        assert_eq!(
            parse_query_dsl(&big_in).unwrap_err().code,
            ErrorCode::InvalidDsl
        );
    }

    #[test]
    fn depth_and_node_count_limits() {
        let mut inner = serde_json::json!({"field":"a","op":"eq","value":1});
        for _ in 0..7 {
            inner = serde_json::json!({"and":[inner]});
        }
        let ok = serde_json::json!({"from":"t","filter":inner}).to_string();
        assert!(parse_query_dsl(&ok).is_ok(), "depth 8 should pass");

        let mut inner = serde_json::json!({"field":"a","op":"eq","value":1});
        for _ in 0..8 {
            inner = serde_json::json!({"and":[inner]});
        }
        let bad = serde_json::json!({"from":"t","filter":inner}).to_string();
        assert_eq!(
            parse_query_dsl(&bad).unwrap_err().code,
            ErrorCode::InvalidDsl
        );

        let ok_nodes = serde_json::json!({"from":"t","filter":{"and":(0..63).map(|i| serde_json::json!({"field":"f","op":"eq","value":i})).collect::<Vec<_>>()}}).to_string();
        assert!(
            parse_query_dsl(&ok_nodes).is_ok(),
            "63 leaves + 1 root = 64 nodes should pass"
        );
        let bad_nodes = serde_json::json!({"from":"t","filter":{"and":(0..64).map(|i| serde_json::json!({"field":"f","op":"eq","value":i})).collect::<Vec<_>>()}}).to_string();
        assert_eq!(
            parse_query_dsl(&bad_nodes).unwrap_err().code,
            ErrorCode::InvalidDsl
        );
    }
}
