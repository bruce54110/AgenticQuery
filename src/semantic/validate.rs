use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::error::ModelSpecError;
use super::expr::ExpressionKind;
use super::model::{
    Cardinality, DataType, DatasetDef, FilterOpKind, FilterParam, ModelFile, is_logical_name,
    is_physical_ident,
};
use super::parser::parse_expression;

const MAX_SOURCE_LEN: usize = 256;
const MAX_IN_ITEMS: usize = 1_000;
const MAX_REL_COLUMNS: usize = 16;
const MAX_KEYWORDS_PER_RULE: usize = 100;
const MAX_TIME_SPAN_DAYS: i64 = 3_650;
const MAX_LIMIT_CAP: i64 = 100_000;

fn err_cfg(path: impl Into<String>, message: impl Into<String>, details: Value) -> ModelSpecError {
    ModelSpecError::invalid_config(message, Some(path.into()), details)
}

fn find_field<'a>(ds: &'a DatasetDef, name: &str) -> Option<&'a super::model::FieldDef> {
    ds.fields.iter().find(|f| f.name == name)
}

fn is_timestamp_field(ds: &DatasetDef, name: &str) -> bool {
    find_field(ds, name).is_some_and(|f| f.datatype == DataType::Timestamp)
}

fn is_json_nonnull_scalar(v: &Value) -> bool {
    matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn json_scalar_tag(v: &Value) -> u8 {
    match v {
        Value::String(_) => 0,
        Value::Number(_) => 1,
        Value::Bool(_) => 2,
        _ => 255,
    }
}

fn validate_filter_param(
    p: &FilterParam,
    allowed_fields: &BTreeSet<String>,
    path: &str,
) -> Result<(), ModelSpecError> {
    if !allowed_fields.contains(&p.field) {
        return Err(err_cfg(
            path,
            format!(
                "filter field `{}` is not declared in target dataset",
                p.field
            ),
            json!({ "field": p.field }),
        ));
    }
    match p.op {
        FilterOpKind::Eq
        | FilterOpKind::Ne
        | FilterOpKind::Gt
        | FilterOpKind::Gte
        | FilterOpKind::Lt
        | FilterOpKind::Lte => {
            if !is_json_nonnull_scalar(&p.value) {
                return Err(err_cfg(
                    path,
                    format!("filter op `{:?}` requires a non-null scalar value", p.op),
                    json!({ "field": p.field }),
                ));
            }
        }
        FilterOpKind::In => {
            let arr = match &p.value {
                Value::Array(a) if (1..=MAX_IN_ITEMS).contains(&a.len()) => a,
                _ => {
                    return Err(err_cfg(
                        path,
                        "`in` filter requires an array with 1..=1000 elements",
                        json!({ "field": p.field }),
                    ));
                }
            };
            if !arr.iter().all(is_json_nonnull_scalar) {
                return Err(err_cfg(
                    path,
                    "`in` array elements must be non-null scalars",
                    json!({ "field": p.field }),
                ));
            }
            let tag = json_scalar_tag(&arr[0]);
            if arr.iter().any(|v| json_scalar_tag(v) != tag) {
                return Err(err_cfg(
                    path,
                    "`in` array elements must share one scalar type",
                    json!({ "field": p.field }),
                ));
            }
        }
        FilterOpKind::IsNull => {
            if !p.value.is_null() {
                return Err(err_cfg(
                    path,
                    "`is_null` filter must omit value or set it to null",
                    json!({ "field": p.field }),
                ));
            }
        }
    }
    Ok(())
}

fn validate_header_and_datasets(model: &ModelFile) -> Result<(), ModelSpecError> {
    if !is_logical_name(&model.name) {
        return Err(err_cfg(
            "name",
            "model name must be lower_snake_case ASCII (1..=63 chars)",
            json!({}),
        ));
    }
    if model.datasets.is_empty() {
        return Err(err_cfg(
            "datasets",
            "model must contain at least one dataset",
            json!({}),
        ));
    }
    let mut ds_names = BTreeSet::new();
    for (i, ds) in model.datasets.iter().enumerate() {
        let base = format!("datasets[{i}]");
        if !is_logical_name(&ds.name) {
            return Err(err_cfg(
                format!("{base}.name"),
                "dataset name must match logical name rule",
                json!({ "value": ds.name }),
            ));
        }
        if !ds_names.insert(&ds.name) {
            return Err(err_cfg(
                format!("{base}.name"),
                "duplicate dataset name",
                json!({}),
            ));
        }
        if ds.source.trim().is_empty()
            || ds.source.chars().count() > MAX_SOURCE_LEN
            || ds.source.contains('\0')
        {
            return Err(err_cfg(
                format!("{base}.source"),
                "dataset source length and character rule violated (1..=256 chars)",
                json!({}),
            ));
        }
    }
    Ok(())
}

fn validate_fields_and_metrics(model: &ModelFile) -> Result<(), ModelSpecError> {
    for (i, ds) in model.datasets.iter().enumerate() {
        let base = format!("datasets[{i}]");
        if ds.fields.is_empty() {
            return Err(err_cfg(
                format!("{base}.fields"),
                "dataset fields must not be empty",
                json!({}),
            ));
        }
        let mut field_names = BTreeSet::new();
        for (j, f) in ds.fields.iter().enumerate() {
            if !is_logical_name(&f.name) {
                return Err(err_cfg(
                    format!("{base}.fields[{j}].name"),
                    "field name must be lower_snake_case ASCII",
                    json!({ "value": f.name }),
                ));
            }
            if !field_names.insert(&f.name) {
                return Err(err_cfg(
                    format!("{base}.fields[{j}].name"),
                    "duplicate field name",
                    json!({}),
                ));
            }
        }
        if ds.primary_key.is_empty() {
            return Err(err_cfg(
                format!("{base}.primary_key"),
                "primary_key must not be empty",
                json!({}),
            ));
        }
        let mut pk_seen = BTreeSet::new();
        for (k, pk) in ds.primary_key.iter().enumerate() {
            if !field_names.contains(pk) || !pk_seen.insert(pk) {
                return Err(err_cfg(
                    format!("{base}.primary_key[{k}]"),
                    format!("invalid or duplicate primary_key field `{pk}`"),
                    json!({}),
                ));
            }
        }
        if let Some(tf) = &ds.time_field
            && !is_timestamp_field(ds, tf)
        {
            return Err(err_cfg(
                format!("{base}.time_field"),
                format!("dataset time_field `{tf}` must be a declared timestamp field"),
                json!({}),
            ));
        }
        let mut metric_names = BTreeSet::new();
        for (k, m) in ds.metrics.iter().enumerate() {
            let mp = format!("{base}.metrics[{k}]");
            if !is_logical_name(&m.name) {
                return Err(err_cfg(
                    format!("{mp}.name"),
                    "metric name must be lower_snake_case ASCII",
                    json!({}),
                ));
            }
            if !metric_names.insert(&m.name) {
                return Err(err_cfg(
                    format!("{mp}.name"),
                    "duplicate metric name within dataset",
                    json!({}),
                ));
            }
            if m.label.trim().is_empty() {
                return Err(err_cfg(
                    format!("{mp}.label"),
                    "metric label must not be blank",
                    json!({}),
                ));
            }
            if let Some(tf) = &m.time_field
                && !is_timestamp_field(ds, tf)
            {
                return Err(err_cfg(
                    format!("{mp}.time_field"),
                    format!("metric time_field `{tf}` must be a declared timestamp field"),
                    json!({}),
                ));
            }
        }
    }
    Ok(())
}

fn validate_trust(model: &ModelFile) -> Result<(), ModelSpecError> {
    let t = &model.trust;
    let ds0 = &model.datasets[0];
    if t.timezone.is_empty() || t.timezone.chars().any(char::is_whitespace) {
        return Err(err_cfg(
            "trust.timezone",
            "trust.timezone must be a non-empty IANA name without whitespace",
            json!({}),
        ));
    }
    if !(1..=MAX_TIME_SPAN_DAYS).contains(&t.max_time_span_days) {
        return Err(err_cfg(
            "trust.max_time_span_days",
            "trust.max_time_span_days must be in 1..=3650",
            json!({}),
        ));
    }
    if t.default_limit < 1
        || !(1..=MAX_LIMIT_CAP).contains(&t.max_limit)
        || t.default_limit > t.max_limit
    {
        return Err(err_cfg(
            "trust.default_limit",
            "limits require 1 <= default_limit <= max_limit <= 100000",
            json!({}),
        ));
    }
    if let Some(tf) = &t.primary_time_field
        && !is_timestamp_field(ds0, tf)
    {
        return Err(err_cfg(
            "trust.primary_time_field",
            format!("trust.primary_time_field `{tf}` must be a timestamp field of datasets[0]"),
            json!({}),
        ));
    }
    let ds0_fields: BTreeSet<String> = ds0.fields.iter().map(|f| f.name.clone()).collect();
    for (idx, p) in t.fixed_filters.iter().enumerate() {
        validate_filter_param(p, &ds0_fields, &format!("trust.fixed_filters[{idx}]"))?;
    }
    Ok(())
}

fn validate_relationships(model: &ModelFile) -> Result<(), ModelSpecError> {
    let ds_map: BTreeMap<&str, &DatasetDef> = model
        .datasets
        .iter()
        .map(|d| (d.name.as_str(), d))
        .collect();
    let mut rel_names = BTreeSet::new();
    let mut edges = BTreeSet::new();
    for (i, r) in model.relationships.iter().enumerate() {
        let base = format!("relationships[{i}]");
        if !is_logical_name(&r.name) || !rel_names.insert(&r.name) {
            return Err(err_cfg(
                format!("{base}.name"),
                "relationship name must be unique lower_snake_case ASCII",
                json!({}),
            ));
        }
        let from_ds = ds_map.get(r.from.as_str()).ok_or_else(|| {
            err_cfg(
                format!("{base}.from"),
                format!("unknown from dataset `{}`", r.from),
                json!({}),
            )
        })?;
        let to_ds = ds_map.get(r.to.as_str()).ok_or_else(|| {
            err_cfg(
                format!("{base}.to"),
                format!("unknown to dataset `{}`", r.to),
                json!({}),
            )
        })?;
        let n = r.from_columns.len();
        if n == 0 || n > MAX_REL_COLUMNS || n != r.to_columns.len() {
            return Err(err_cfg(
                format!("{base}.from_columns"),
                "from_columns and to_columns must be non-empty, equal length (<=16)",
                json!({}),
            ));
        }
        if r.from_columns
            .iter()
            .any(|c| find_field(from_ds, c).is_none())
        {
            return Err(err_cfg(
                format!("{base}.from_columns"),
                "from_columns must reference declared fields of `from` dataset",
                json!({}),
            ));
        }
        if r.to_columns.iter().any(|c| find_field(to_ds, c).is_none()) {
            return Err(err_cfg(
                format!("{base}.to_columns"),
                "to_columns must reference declared fields of `to` dataset",
                json!({}),
            ));
        }
        if !matches!(
            r.cardinality,
            Cardinality::ManyToOne | Cardinality::OneToOne
        ) {
            return Err(err_cfg(
                format!("{base}.cardinality"),
                "unsupported cardinality",
                json!({}),
            ));
        }
        if !edges.insert((&r.from, &r.to, &r.from_columns, &r.to_columns)) {
            return Err(err_cfg(
                base.to_string(),
                "duplicate relationship edge between same datasets and columns",
                json!({}),
            ));
        }
    }

    let ds0 = &model.datasets[0];
    let other_has_metrics = model.datasets[1..].iter().any(|d| !d.metrics.is_empty());
    let ds0_is_target = model.relationships.iter().any(|r| r.to == ds0.name);
    if ds0.metrics.is_empty() && ds0_is_target && other_has_metrics {
        return Err(err_cfg(
            "datasets[0]",
            "first dataset appears to be a pure dimension; place primary fact dataset first in datasets",
            json!({}),
        ));
    }
    Ok(())
}

fn validate_policy_and_keywords(model: &ModelFile) -> Result<(), ModelSpecError> {
    if let Some(policy) = &model.policy {
        if policy.label.as_ref().is_some_and(|l| l.trim().is_empty()) {
            return Err(err_cfg(
                "policy.label",
                "policy.label must not be blank if present",
                json!({}),
            ));
        }
        for (ds_name, filters) in &policy.dataset_filters {
            let ds = model
                .datasets
                .iter()
                .find(|d| &d.name == ds_name)
                .ok_or_else(|| {
                    err_cfg(
                        format!("policy.dataset_filters.{ds_name}"),
                        format!("policy references unknown dataset `{ds_name}`"),
                        json!({}),
                    )
                })?;
            let allowed: BTreeSet<String> = ds.fields.iter().map(|f| f.name.clone()).collect();
            for (j, p) in filters.iter().enumerate() {
                validate_filter_param(
                    p,
                    &allowed,
                    &format!("policy.dataset_filters.{ds_name}[{j}]"),
                )?;
            }
        }
    }

    let mut metric_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for ds in &model.datasets {
        for m in &ds.metrics {
            *metric_counts.entry(m.name.as_str()).or_insert(0) += 1;
        }
    }
    for (i, kw) in model.trust.keywords.iter().enumerate() {
        let base = format!("trust.keywords[{i}]");
        if kw.words.is_empty()
            || kw.words.len() > MAX_KEYWORDS_PER_RULE
            || kw.words.iter().any(|w| w.trim().is_empty())
        {
            return Err(err_cfg(
                format!("{base}.words"),
                "keywords.words must be non-empty list of non-blank strings",
                json!({}),
            ));
        }
        if kw.allow_metrics.is_empty() {
            return Err(err_cfg(
                format!("{base}.allow_metrics"),
                "allow_metrics must not be empty",
                json!({}),
            ));
        }
        let mut seen = BTreeSet::new();
        for (j, m) in kw.allow_metrics.iter().enumerate() {
            if !seen.insert(m) {
                return Err(err_cfg(
                    format!("{base}.allow_metrics[{j}]"),
                    "duplicate metric in allow_metrics",
                    json!({}),
                ));
            }
            match metric_counts.get(m.as_str()) {
                None => {
                    return Err(err_cfg(
                        format!("{base}.allow_metrics[{j}]"),
                        format!("allow_metrics references unknown metric `{m}`"),
                        json!({}),
                    ));
                }
                Some(1) => {}
                _ => {
                    return Err(err_cfg(
                        format!("{base}.allow_metrics[{j}]"),
                        format!(
                            "allow_metrics references ambiguous metric `{m}` defined in multiple datasets"
                        ),
                        json!({}),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_expressions(model: &ModelFile) -> Result<(), ModelSpecError> {
    for (i, ds) in model.datasets.iter().enumerate() {
        let field_names: BTreeSet<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
        for (j, f) in ds.fields.iter().enumerate() {
            let path = format!("datasets[{i}].fields[{j}].expression");
            let parsed = parse_expression(&f.expression, ExpressionKind::FieldScalar)
                .map_err(|e| e.with_model_path(path.clone()))?;
            for pcol in &parsed.summary.physical_columns {
                if !is_physical_ident(pcol) {
                    return Err(err_cfg(
                        &path,
                        format!("invalid physical column identifier `{pcol}`"),
                        json!({}),
                    ));
                }
            }
            super::expr::check_expression_types(&parsed.root, ds)
                .map_err(|e| e.with_model_path(path))?;
        }
        for (k, m) in ds.metrics.iter().enumerate() {
            let path = format!("datasets[{i}].metrics[{k}].expression");
            let parsed = parse_expression(&m.expression, ExpressionKind::MetricAggregate)
                .map_err(|e| e.with_model_path(path.clone()))?;
            for lfield in &parsed.summary.logical_fields {
                if !is_logical_name(lfield) || !field_names.contains(lfield.as_str()) {
                    return Err(err_cfg(
                        &path,
                        format!(
                            "metric expression references undeclared or invalid logical field `{lfield}`"
                        ),
                        json!({ "field": lfield }),
                    ));
                }
            }
            for pcol in &parsed.summary.physical_columns {
                if !is_physical_ident(pcol) {
                    return Err(err_cfg(
                        &path,
                        format!("invalid physical column identifier `{pcol}`"),
                        json!({}),
                    ));
                }
            }
            super::expr::check_expression_types(&parsed.root, ds)
                .map_err(|e| e.with_model_path(path))?;
        }
    }
    Ok(())
}

/// 从 YAML 文本加载模型：执行 YAML 安全预扫描、结构反序列化与默认值填充，并执行全量静态校验。
///
/// # Errors
///
/// 返回 [`ModelSpecError`]，错误码为 `MODEL_PARSE_ERROR`（YAML 结构/预检失败）、`INVALID_MODEL_CONFIG`（交叉引用、用途或静态类型失败）、`EXPRESSION_SYNTAX_ERROR`（表达式语法或超限）或 `UNSUPPORTED_EXPRESSION`（白名单外语法）。所有失败均发生在任何数据库访问之前。
pub fn parse_model(yaml_text: &str) -> Result<ModelFile, ModelSpecError> {
    let model = super::model::from_yaml(yaml_text)?;
    validate_model(&model)?;
    Ok(model)
}

/// 对已构造的模型执行全量静态校验（幂等、纯内存、不修改模型内容也不访问数据源）。
///
/// # Errors
///
/// 与 [`parse_model`] 使用相同的静态校验错误码和路径约定；即使调用方绕过 YAML 反序列化手工构造了 `ModelFile`，非法逻辑名称与引用同样会被拒绝。
pub fn validate_model(model: &ModelFile) -> Result<(), ModelSpecError> {
    validate_header_and_datasets(model)?;
    validate_fields_and_metrics(model)?;
    validate_trust(model)?;
    validate_relationships(model)?;
    validate_policy_and_keywords(model)?;
    validate_expressions(model)?;
    Ok(())
}
