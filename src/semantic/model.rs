use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

fn default_true() -> bool {
    true
}

/// 逻辑字段声明的数据类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    /// 字符串。
    String,
    /// 数值。
    Number,
    /// 十进制精确数值。
    Decimal,
    /// 布尔。
    Boolean,
    /// 时间戳。
    Timestamp,
}

/// 指标可加性标注。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Additivity {
    /// 可跨组累加。
    Additive,
    /// 不可直接累加。
    NonAdditive,
    /// 期末快照值。
    TimeLast,
}

/// 关联关系基数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cardinality {
    /// 多对一。
    ManyToOne,
    /// 一对一。
    OneToOne,
}

/// 过滤条件操作符。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOpKind {
    /// 等于。
    Eq,
    /// 不等于。
    Ne,
    /// 大于。
    Gt,
    /// 大于等于。
    Gte,
    /// 小于。
    Lt,
    /// 小于等于。
    Lte,
    /// 集合包含。
    In,
    /// 为空判断。
    IsNull,
}

/// 结构化过滤条件 `{field, op, value}`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterParam {
    pub field: String,
    pub op: FilterOpKind,
    #[serde(default)]
    pub value: Value,
}

/// 关键词与允许指标映射规则。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeywordRule {
    pub words: Vec<String>,
    pub allow_metrics: Vec<String>,
}

/// 模型护栏与默认参数配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrustConfig {
    pub timezone: String,
    pub primary_time_field: Option<String>,
    pub max_time_span_days: i64,
    pub default_limit: i64,
    pub max_limit: i64,
    pub fixed_filters: Vec<FilterParam>,
    pub keywords: Vec<KeywordRule>,
    pub require_raw_query: bool,
    pub require_time_range: bool,
}

impl Default for TrustConfig {
    fn default() -> Self {
        Self {
            timezone: "Asia/Shanghai".to_string(),
            primary_time_field: None,
            max_time_span_days: 90,
            default_limit: 50,
            max_limit: 200,
            fixed_filters: Vec::new(),
            keywords: Vec::new(),
            require_raw_query: false,
            require_time_range: false,
        }
    }
}

/// 模型内嵌行权限配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPolicy {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub dataset_filters: BTreeMap<String, Vec<FilterParam>>,
}

/// 模型中的逻辑字段定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    pub name: String,
    pub expression: String,
    pub datatype: DataType,
    #[serde(default = "default_true")]
    pub exposed: bool,
}

/// 模型中的指标定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricDef {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub expression: String,
    #[serde(default)]
    pub additivity: Option<Additivity>,
    #[serde(default)]
    pub time_field: Option<String>,
}

/// 模型中的数据集定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatasetDef {
    pub name: String,
    pub source: String,
    pub primary_key: Vec<String>,
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub time_field: Option<String>,
    #[serde(default)]
    pub metrics: Vec<MetricDef>,
}

/// 数据集间的关联关系定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipDef {
    pub name: String,
    pub from: String,
    pub to: String,
    pub from_columns: Vec<String>,
    pub to_columns: Vec<String>,
    pub cardinality: Cardinality,
}

/// 完整语义模型文件结构。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFile {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub datasets: Vec<DatasetDef>,
    #[serde(default)]
    pub relationships: Vec<RelationshipDef>,
    #[serde(default)]
    pub trust: TrustConfig,
    #[serde(default)]
    pub policy: Option<ModelPolicy>,
}

pub(crate) fn is_logical_name(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=63).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

pub(crate) fn is_physical_ident(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=128).contains(&b.len())
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

const MAX_MODEL_BYTES: usize = 1_048_576;
const MAX_YAML_FLOW_DEPTH: usize = 64;

fn precheck_err(message: &str, reason: &str) -> crate::semantic::error::ModelSpecError {
    crate::semantic::error::ModelSpecError::new(
        crate::semantic::error::ModelSpecErrorCode::ModelParse,
        message,
        None,
        serde_json::json!({ "reason": reason }),
        None,
    )
}

fn starts_block_scalar(line: &str) -> bool {
    let b = line.as_bytes();
    let mut i = 0usize;
    let mut sq = false;
    let mut dq = false;
    while i < b.len() {
        if sq {
            if b[i] == b'\'' {
                if b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                sq = false;
            }
            i += 1;
            continue;
        }
        if dq {
            if b[i] == b'\\' {
                i += 2;
                continue;
            }
            if b[i] == b'"' {
                dq = false;
            }
            i += 1;
            continue;
        }
        if b[i] == b'\'' {
            sq = true;
            i += 1;
            continue;
        }
        if b[i] == b'"' {
            dq = true;
            i += 1;
            continue;
        }
        if b[i] == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            break;
        }
        if b[i] == b':' {
            let mut k = i + 1;
            while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
                k += 1;
            }
            if k < b.len() && (b[k] == b'|' || b[k] == b'>') {
                match b.get(k + 1) {
                    None => return true,
                    Some(&c)
                        if c.is_ascii_whitespace()
                            || c == b'-'
                            || c == b'+'
                            || c.is_ascii_digit() =>
                    {
                        return true;
                    }
                    _ => {}
                }
            }
        }
        i += 1;
    }
    false
}

#[derive(Default)]
struct YamlPrecheckState {
    in_single: bool,
    in_double: bool,
    flow_depth: usize,
}

fn scan_yaml_plain_line(
    line: &str,
    st: &mut YamlPrecheckState,
) -> Result<(), crate::semantic::error::ModelSpecError> {
    let b = line.as_bytes();
    let mut last_sig: Option<u8> = None;
    let mut j = 0usize;
    while j < b.len() {
        if st.in_single {
            if b[j] == b'\'' {
                if b.get(j + 1) == Some(&b'\'') {
                    j += 2;
                    continue;
                }
                st.in_single = false;
            }
            j += 1;
            continue;
        }
        if st.in_double {
            if b[j] == b'\\' {
                j += 2;
                continue;
            }
            if b[j] == b'"' {
                st.in_double = false;
            }
            j += 1;
            continue;
        }
        match b[j] {
            b' ' | b'\t' => {
                j += 1;
                continue;
            }
            b'#' if j == 0 || b[j - 1].is_ascii_whitespace() => break,
            b'\'' => {
                st.in_single = true;
                last_sig = Some(b'\'');
            }
            b'"' => {
                st.in_double = true;
                last_sig = Some(b'"');
            }
            b'[' | b'{' => {
                st.flow_depth += 1;
                if st.flow_depth > MAX_YAML_FLOW_DEPTH {
                    return Err(precheck_err(
                        "YAML flow nesting exceeds depth limit",
                        "size_limit",
                    ));
                }
                last_sig = Some(b[j]);
            }
            b']' | b'}' => {
                st.flow_depth = st.flow_depth.saturating_sub(1);
                last_sig = Some(b[j]);
            }
            b'&' | b'*' => {
                let next_ok = b
                    .get(j + 1)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
                let at_node_start = matches!(
                    last_sig,
                    None | Some(b':' | b',' | b'[' | b'{' | b'?' | b'-')
                );
                if next_ok && at_node_start {
                    return Err(precheck_err(
                        "YAML anchors, aliases and merge keys are not allowed; expand values explicitly",
                        "yaml_anchor_or_alias",
                    ));
                }
                last_sig = Some(b[j]);
            }
            b'<' if b.get(j + 1) == Some(&b'<') => {
                let merge_tail = match b.get(j + 2) {
                    None => true,
                    Some(&c) if c == b':' || c.is_ascii_whitespace() => true,
                    _ => false,
                };
                if merge_tail && matches!(last_sig, None | Some(b'-')) {
                    return Err(precheck_err(
                        "YAML merge keys (`<<:`) are not allowed",
                        "yaml_anchor_or_alias",
                    ));
                }
                last_sig = Some(b[j]);
            }
            other => last_sig = Some(other),
        }
        j += 1;
    }
    Ok(())
}

pub(crate) fn precheck_yaml(raw: &str) -> Result<(), crate::semantic::error::ModelSpecError> {
    if raw.len() > MAX_MODEL_BYTES {
        return Err(precheck_err(
            "model YAML exceeds 1 MiB size limit",
            "size_limit",
        ));
    }
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut skip_line = vec![false; lines.len()];
    let mut block_indent: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if let Some(bi) = block_indent {
            if line.trim().is_empty() || indent > bi {
                skip_line[idx] = true;
                continue;
            }
            block_indent = None;
        }
        if starts_block_scalar(line) {
            block_indent = Some(indent);
        }
    }

    let mut st = YamlPrecheckState::default();
    for (idx, line) in lines.iter().enumerate() {
        if !skip_line[idx] {
            scan_yaml_plain_line(line, &mut st)?;
        }
    }
    Ok(())
}

pub(crate) fn from_yaml(
    yaml_text: &str,
) -> Result<ModelFile, crate::semantic::error::ModelSpecError> {
    precheck_yaml(yaml_text)?;
    serde_yaml::from_str::<ModelFile>(yaml_text).map_err(|e| {
        let loc = e
            .location()
            .map(|l| format!(" at line {}, column {}", l.line(), l.column()))
            .unwrap_or_default();
        crate::semantic::error::ModelSpecError::new(
            crate::semantic::error::ModelSpecErrorCode::ModelParse,
            format!("invalid YAML model{loc}: {}", e),
            None,
            serde_json::json!({ "reason": "yaml_syntax_or_schema" }),
            Some(e),
        )
    })
}

#[cfg(test)]
mod precheck_tests {
    use super::*;

    #[test]
    fn precheck_rejects_anchors_aliases_merges_and_size() {
        let oversized = format!("a: \"{}\"", "x".repeat(1_048_600));
        for bad in [
            "trust: &t\n  timezone: UTC\n",
            "x: &base { a: 1 }\n",
            "x: *base\n",
            "<<: *base\n",
            oversized.as_str(),
        ] {
            let err = precheck_yaml(bad).expect_err("expected precheck rejection");
            assert_eq!(err.code().as_str(), "MODEL_PARSE_ERROR");
        }
        for ok in [
            "a: \"*not_alias\"\n",
            "a: '*also_ok'\n",
            "expr: SUM(a * b)\n",
            "d: |\n  * item1\n  * item2\n",
        ] {
            precheck_yaml(ok).unwrap_or_else(|e| panic!("false positive on `{ok}`: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_predicates_and_trust_defaults() {
        assert!(is_logical_name("a"));
        assert!(is_logical_name("cash_received"));
        assert!(!is_logical_name("_a"));
        assert!(!is_logical_name("OrderID"));
        assert!(is_physical_ident("OrderID"));
        assert!(is_physical_ident("_ts"));
        assert!(!is_physical_ident("1col"));
        let t = TrustConfig::default();
        assert_eq!(t.timezone, "Asia/Shanghai");
        assert_eq!(t.max_time_span_days, 90);
        assert_eq!(t.default_limit, 50);
        assert_eq!(t.max_limit, 200);
    }
}
