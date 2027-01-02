use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::semantic::{DataType, DatasetDef, FilterOpKind, ModelFile};

use super::error::MetricQueryError;

const MAX_IN_ITEMS: usize = 1_000;
const MAX_METRICS_PER_QUERY: usize = 5;
const MAX_DIMENSIONS_PER_QUERY: usize = 4;
const TOP_ALLOWED_KEYS: [&str; 7] = [
    "metrics",
    "dimensions",
    "filters",
    "sort",
    "limit",
    "time_range",
    "time_field",
];
const FILTER_ALLOWED_KEYS: [&str; 3] = ["field", "op", "value"];
const SORT_ALLOWED_KEYS: [&str; 2] = ["by", "order"];

#[derive(Debug)]
pub(crate) struct ValidatedFilter {
    pub field_index: usize,
    pub op: FilterOpKind,
    pub value: Value,
}

#[derive(Debug)]
pub(crate) struct ValidatedSort {
    pub position: usize,
    pub descending: bool,
}

#[derive(Debug)]
pub(crate) struct ValidatedQuery {
    pub dimensions: Vec<usize>,
    pub metrics: Vec<usize>,
    pub filters: Vec<ValidatedFilter>,
    pub sort: Vec<ValidatedSort>,
    pub limit: i64,
    pub time_window: Option<super::time::TimeWindow>,
}

struct ResolvedFilter<'a> {
    index: usize,
    field_index: usize,
    op: &'a str,
    value: Option<&'a Value>,
}

/// 构造带指定路径与详情的 E_INVALID_QUERY 错误的内部简写。
fn invalid(path: Option<String>, message: impl Into<String>, details: Value) -> MetricQueryError {
    MetricQueryError::invalid_query(path, message, details)
}

/// 构造未知/禁用参数键错误：路径指向该键名，details 记录 unknown_key 便于 Agent 定位拼写问题。
fn unknown_key_error(path: &str, unknown_key: &str) -> MetricQueryError {
    invalid(
        Some(path.to_string()),
        format!("unknown or unsupported parameter key '{unknown_key}'"),
        json!({"unknown_key": unknown_key}),
    )
}

/// 检查对象键是否全在白名单内；多个未知键时按字典序排序取首个，保证错误返回确定性。
fn check_unknown_keys(
    map: &Map<String, Value>,
    allowed: &[&str],
    path_for: impl Fn(&str) -> String,
) -> Result<(), MetricQueryError> {
    let mut unknown: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|k| !allowed.contains(k))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let first = unknown[0];
    Err(unknown_key_error(&path_for(first), first))
}

/// 校验必填字符串键：缺键报 item_path，类型非字符串报 key_path（供阶段 1 结构检查区分路径粒度）。
fn required_string_field<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    item_path: &str,
    key_path: &str,
) -> Result<&'a str, MetricQueryError> {
    match obj.get(key) {
        None => Err(invalid(
            Some(item_path.to_string()),
            format!("missing required key '{key}'"),
            json!({}),
        )),
        Some(v) => v.as_str().ok_or_else(|| {
            invalid(
                Some(key_path.to_string()),
                format!("'{key}' must be a string"),
                json!({}),
            )
        }),
    }
}

/// 阶段 1：拒绝非对象入参与未在白名单内的未知顶层/嵌套键，校验 `time_field` 非空字符串类型及各数组形状。
/// 本阶段刻意不解析 op/order 枚举值，防止提前失败破坏跨字段优先级。
fn stage1_validate_structure(request: &Value) -> Result<&Map<String, Value>, MetricQueryError> {
    let map = request
        .as_object()
        .ok_or_else(|| invalid(None, "query request must be a JSON object", json!({})))?;
    check_unknown_keys(map, &TOP_ALLOWED_KEYS, str::to_string)?;
    if let Some(tf) = map.get("time_field")
        && !tf.as_str().is_some_and(|s| !s.is_empty())
    {
        return Err(invalid(
            Some("time_field".to_string()),
            "time_field must be a non-empty string when provided",
            json!({}),
        ));
    }

    if !map.get("metrics").is_some_and(Value::is_array) {
        return Err(invalid(
            Some("metrics".to_string()),
            "metrics is required and must be an array",
            json!({}),
        ));
    }
    for key in ["dimensions", "filters", "sort"] {
        if let Some(v) = map.get(key)
            && !v.is_array()
        {
            return Err(invalid(
                Some(key.to_string()),
                format!("{key} must be an array"),
                json!({}),
            ));
        }
    }

    if let Some(filters) = map.get("filters").and_then(Value::as_array) {
        for (i, item) in filters.iter().enumerate() {
            let item_path = format!("filters[{i}]");
            let obj = item.as_object().ok_or_else(|| {
                invalid(
                    Some(item_path.clone()),
                    "filter item must be an object",
                    json!({}),
                )
            })?;
            check_unknown_keys(obj, &FILTER_ALLOWED_KEYS, |_| item_path.clone())?;
            required_string_field(obj, "field", &item_path, &format!("{item_path}.field"))?;
            required_string_field(obj, "op", &item_path, &format!("{item_path}.op"))?;
        }
    }

    if let Some(sort) = map.get("sort").and_then(Value::as_array) {
        for (i, item) in sort.iter().enumerate() {
            let item_path = format!("sort[{i}]");
            let obj = item.as_object().ok_or_else(|| {
                invalid(
                    Some(item_path.clone()),
                    "sort item must be an object",
                    json!({}),
                )
            })?;
            check_unknown_keys(obj, &SORT_ALLOWED_KEYS, |_| item_path.clone())?;
            required_string_field(obj, "by", &item_path, &format!("{item_path}.by"))?;
        }
    }

    Ok(map)
}

/// 提取字符串数组并做元素类型与非重复校验；重复报错归数组级路径，元素非字符串归具体下标。
fn extract_unique_strings(
    value: &Value,
    array_label: &str,
) -> Result<Vec<String>, MetricQueryError> {
    let arr = value.as_array().ok_or_else(|| {
        invalid(
            Some(array_label.to_string()),
            format!("{array_label} must be an array"),
            json!({}),
        )
    })?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = BTreeSet::new();
    for (i, item) in arr.iter().enumerate() {
        let s = item.as_str().ok_or_else(|| {
            invalid(
                Some(format!("{array_label}[{i}]")),
                format!("{array_label} items must be strings"),
                json!({}),
            )
        })?;
        if !seen.insert(s) {
            return Err(invalid(
                Some(array_label.to_string()),
                format!("{array_label} must not contain duplicates"),
                json!({}),
            ));
        }
        out.push(s.to_string());
    }
    Ok(out)
}

struct RawShapes {
    metric_names: Vec<String>,
    dim_names: Vec<String>,
    limit: Option<i64>,
}

/// 阶段 2：校验 metrics 非空且无重复、dimensions 无重复，以及 limit 是否为严格 JSON 整数（拒绝 10.0 浮点写法）。
fn stage2_validate_shapes(map: &Map<String, Value>) -> Result<RawShapes, MetricQueryError> {
    let metric_names = extract_unique_strings(&map["metrics"], "metrics")?;
    if metric_names.is_empty() {
        return Err(invalid(
            Some("metrics".to_string()),
            "metrics must not be empty",
            json!({}),
        ));
    }
    let dim_names = match map.get("dimensions") {
        Some(v) => extract_unique_strings(v, "dimensions")?,
        None => Vec::new(),
    };

    let limit = match map.get("limit") {
        None => None,
        Some(v) if v.is_i64() || v.is_u64() => Some(
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .unwrap_or(i64::MAX),
        ),
        Some(_) => {
            return Err(invalid(
                Some("limit".to_string()),
                "limit must be a positive JSON integer",
                json!({}),
            ));
        }
    };
    Ok(RawShapes {
        metric_names,
        dim_names,
        limit,
    })
}

/// 按逻辑字段名解析 datasets[0].fields 下标：先判存在（E_NAME_NOT_FOUND），再判 exposed=false（FIELD_NOT_EXPOSED）。
fn resolve_field_index(
    dataset: &DatasetDef,
    name: &str,
    path: &str,
) -> Result<usize, MetricQueryError> {
    let idx = dataset
        .fields
        .iter()
        .position(|f| f.name == name)
        .ok_or_else(|| {
            MetricQueryError::name_not_found(
                Some(path.to_string()),
                format!("field '{name}' is not declared on target dataset"),
                json!({"field": name}),
            )
        })?;
    if !dataset.fields[idx].exposed {
        return Err(MetricQueryError::field_not_exposed(
            Some(path.to_string()),
            name,
        ));
    }
    Ok(idx)
}

struct ResolvedNames<'a> {
    metrics: Vec<usize>,
    dimensions: Vec<usize>,
    filters: Vec<ResolvedFilter<'a>>,
}

/// 阶段 3：按 metrics → dimensions → filters 顺序做名称存在性与开放权限解析，只返回下标不碰值类型。
fn stage3_resolve_names<'a>(
    dataset: &DatasetDef,
    map: &'a Map<String, Value>,
    shapes: &RawShapes,
) -> Result<ResolvedNames<'a>, MetricQueryError> {
    let mut metrics = Vec::with_capacity(shapes.metric_names.len());
    for (i, name) in shapes.metric_names.iter().enumerate() {
        let idx = dataset
            .metrics
            .iter()
            .position(|m| &m.name == name)
            .ok_or_else(|| {
                MetricQueryError::name_not_found(
                    Some(format!("metrics[{i}]")),
                    format!("metric '{name}' is not declared on target dataset"),
                    json!({"metric": name}),
                )
            })?;
        metrics.push(idx);
    }

    let mut dimensions = Vec::with_capacity(shapes.dim_names.len());
    for (i, name) in shapes.dim_names.iter().enumerate() {
        dimensions.push(resolve_field_index(
            dataset,
            name,
            &format!("dimensions[{i}]"),
        )?);
    }

    let mut filters = Vec::new();
    if let Some(arr) = map.get("filters").and_then(Value::as_array) {
        for (i, item) in arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                invalid(
                    Some(format!("filters[{i}]")),
                    "filter item must be an object",
                    json!({}),
                )
            })?;
            let field_name = obj.get("field").and_then(Value::as_str).unwrap_or_default();
            let field_index =
                resolve_field_index(dataset, field_name, &format!("filters[{i}].field"))?;
            let op = obj.get("op").and_then(Value::as_str).unwrap_or_default();
            filters.push(ResolvedFilter {
                index: i,
                field_index,
                op,
                value: obj.get("value"),
            });
        }
    }

    Ok(ResolvedNames {
        metrics,
        dimensions,
        filters,
    })
}

/// 将精确小写的 8 种操作符字符串映射为 01 的 FilterOpKind；大小写不符或未知操作返回 invalid_operator。
fn parse_filter_op(op: &str, index: usize) -> Result<FilterOpKind, MetricQueryError> {
    match op {
        "eq" => Ok(FilterOpKind::Eq),
        "ne" => Ok(FilterOpKind::Ne),
        "gt" => Ok(FilterOpKind::Gt),
        "gte" => Ok(FilterOpKind::Gte),
        "lt" => Ok(FilterOpKind::Lt),
        "lte" => Ok(FilterOpKind::Lte),
        "in" => Ok(FilterOpKind::In),
        "is_null" => Ok(FilterOpKind::IsNull),
        _ => Err(invalid(
            Some(format!("filters[{index}].op")),
            "unsupported filter operator",
            json!({"reason": "invalid_operator"}),
        )),
    }
}

/// 判断非 null JSON 标量的类型是否与字段声明 datatype 匹配（number/decimal 同属 JSON Number 族）。
fn scalar_matches_datatype(value: &Value, datatype: DataType) -> bool {
    match datatype {
        DataType::String => value.is_string(),
        DataType::Number | DataType::Decimal => value.is_number(),
        DataType::Boolean => value.is_boolean(),
        DataType::Timestamp => false,
    }
}

/// 按 FR-005 矩阵校验单个过滤值（eq 系标量、in 长度 1..=1000 且元素同族、is_null 仅允许省略或 null）并返回归一后的值。
fn validate_filter_value(
    datatype: DataType,
    op: FilterOpKind,
    value: Option<&Value>,
    index: usize,
) -> Result<Value, MetricQueryError> {
    let value_path = Some(format!("filters[{index}].value"));
    let bad_value = |reason: &str| {
        invalid(
            value_path.clone(),
            "filter value does not match operator or field datatype",
            json!({"reason": reason}),
        )
    };

    match op {
        FilterOpKind::Eq
        | FilterOpKind::Ne
        | FilterOpKind::Gt
        | FilterOpKind::Gte
        | FilterOpKind::Lt
        | FilterOpKind::Lte => {
            let v = value.ok_or_else(|| bad_value("missing_scalar_value"))?;
            if !scalar_matches_datatype(v, datatype) {
                return Err(bad_value("scalar_type_mismatch"));
            }
            Ok(v.clone())
        }
        FilterOpKind::In => {
            let arr = value
                .and_then(Value::as_array)
                .ok_or_else(|| bad_value("in_array_required"))?;
            if !(1..=MAX_IN_ITEMS).contains(&arr.len()) {
                return Err(bad_value("in_length_out_of_range"));
            }
            if !arr
                .iter()
                .all(|item| scalar_matches_datatype(item, datatype))
            {
                return Err(bad_value("in_element_type_mismatch"));
            }
            Ok(Value::Array(arr.clone()))
        }
        FilterOpKind::IsNull => match value {
            None | Some(Value::Null) => Ok(Value::Null),
            Some(_) => Err(bad_value("is_null_value_must_be_null")),
        },
    }
}

/// 阶段 4 前半：按 filters 顺序校验操作符与值类型；timestamp 字段的所有过滤（含 is_null）统一报 timestamp_filter_unsupported。
fn validate_filters_values(
    dataset: &DatasetDef,
    filters: &[ResolvedFilter<'_>],
) -> Result<Vec<ValidatedFilter>, MetricQueryError> {
    let mut out = Vec::with_capacity(filters.len());
    for f in filters {
        let op = parse_filter_op(f.op, f.index)?;
        let datatype = dataset.fields[f.field_index].datatype;
        if datatype == DataType::Timestamp {
            return Err(invalid(
                Some(format!("filters[{}]", f.index)),
                "timestamp field filters open in stage 03",
                json!({"reason": "timestamp_filter_unsupported"}),
            ));
        }
        let value = validate_filter_value(datatype, op, f.value, f.index)?;
        out.push(ValidatedFilter {
            field_index: f.field_index,
            op,
            value,
        });
    }
    Ok(out)
}

/// 解析排序方向：省略默认 ascending（false），仅接受精确小写 asc/desc，其余返回 sort[i].order 路径错误。
fn parse_sort_descending(value: Option<&Value>, index: usize) -> Result<bool, MetricQueryError> {
    match value {
        None => Ok(false),
        Some(Value::String(s)) if s == "asc" => Ok(false),
        Some(Value::String(s)) if s == "desc" => Ok(true),
        Some(_) => Err(invalid(
            Some(format!("sort[{index}].order")),
            "sort order must be 'asc' or 'desc'",
            json!({}),
        )),
    }
}

/// 校验 sort.by 属于本次已请求列、order 合法且不重复；
/// 当 by 命中当前数据集 exposed=false 字段但不在请求列中时优先报 FIELD_NOT_EXPOSED（防探测敏感列排序）。
fn validate_sort_items(
    map: &Map<String, Value>,
    dataset: &DatasetDef,
    resolved: &ResolvedNames<'_>,
) -> Result<Vec<ValidatedSort>, MetricQueryError> {
    let dims_len = resolved.dimensions.len();
    let mut positions: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for (i, &field_idx) in resolved.dimensions.iter().enumerate() {
        positions.insert(dataset.fields[field_idx].name.clone(), i + 1);
    }
    for (i, &metric_idx) in resolved.metrics.iter().enumerate() {
        positions.insert(dataset.metrics[metric_idx].name.clone(), dims_len + i + 1);
    }

    let mut out = Vec::new();
    let mut seen_by = BTreeSet::new();
    if let Some(arr) = map.get("sort").and_then(Value::as_array) {
        for (i, item) in arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                invalid(
                    Some(format!("sort[{i}]")),
                    "sort item must be an object",
                    json!({}),
                )
            })?;
            let descending = parse_sort_descending(obj.get("order"), i)?;
            let by = obj.get("by").and_then(Value::as_str).unwrap_or_default();
            let by_path = Some(format!("sort[{i}].by"));
            if !seen_by.insert(by) {
                return Err(invalid(
                    by_path,
                    "sort keys must not be duplicated",
                    json!({"by": by}),
                ));
            }
            let position = match positions.get(by) {
                Some(&pos) => pos,
                None => {
                    if dataset.fields.iter().any(|f| f.name == by && !f.exposed) {
                        return Err(MetricQueryError::field_not_exposed(by_path, by));
                    }
                    return Err(invalid(
                        by_path,
                        "sort.by must reference a metric or dimension in this request",
                        json!({"reason": "sort_by_not_requested"}),
                    ));
                }
            };
            out.push(ValidatedSort {
                position,
                descending,
            });
        }
    }
    Ok(out)
}

/// 阶段 4 后半：先查维度与指标同名输出列冲突，再查 sort 规则，最后核对 limit 范围 1..=trust.max_limit。
/// 返回排序键对应的 1-based 最外层输出列位置，供编译器生成纯整数 ORDER BY。
fn validate_sort_and_limit(
    dataset: &DatasetDef,
    resolved: &ResolvedNames<'_>,
    map: &Map<String, Value>,
    default_limit: i64,
    max_limit: i64,
    limit: Option<i64>,
) -> Result<(Vec<ValidatedSort>, i64), MetricQueryError> {
    let dim_names: BTreeSet<&str> = resolved
        .dimensions
        .iter()
        .map(|&idx| dataset.fields[idx].name.as_str())
        .collect();
    for (j, &metric_idx) in resolved.metrics.iter().enumerate() {
        let metric_name = dataset.metrics[metric_idx].name.as_str();
        if dim_names.contains(metric_name) {
            return Err(invalid(
                Some(format!("metrics[{j}]")),
                "dimension name and metric key produce the same output column",
                json!({"conflict_column": metric_name}),
            ));
        }
    }

    let sort = validate_sort_items(map, dataset, resolved)?;
    let effective_limit = limit.unwrap_or(default_limit);
    if effective_limit < 1 || effective_limit > max_limit {
        return Err(invalid(
            Some("limit".to_string()),
            "limit out of allowed range",
            json!({}),
        ));
    }
    Ok((sort, effective_limit))
}

/// 校验单次请求的指标/维度数量护栏（上限固定 5 与 4，针对请求数量而非模型声明总数）。
/// 置于结构检查之后、数组去重与名称解析之前，确保满足 FR-011 优先级。
fn check_count_guardrails(map: &Map<String, Value>) -> Result<(), MetricQueryError> {
    if map
        .get("metrics")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.len() > MAX_METRICS_PER_QUERY)
    {
        return Err(invalid(
            Some("metrics".to_string()),
            "number of metrics per query exceeds limit of 5",
            json!({"reason": "max_metrics_exceeded"}),
        ));
    }
    if map
        .get("dimensions")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.len() > MAX_DIMENSIONS_PER_QUERY)
    {
        return Err(invalid(
            Some("dimensions".to_string()),
            "number of dimensions per query exceeds limit of 4",
            json!({"reason": "max_dimensions_exceeded"}),
        ));
    }
    Ok(())
}

/// 按 FR-014 固定顺序执行完整入参校验：结构/未知键 → 数组形状 → 名称与开放权限 → 过滤值/sort/limit 值域。
pub(crate) fn validate_query_params(
    model: &ModelFile,
    request: &Value,
) -> Result<ValidatedQuery, MetricQueryError> {
    let dataset = model.datasets.first().ok_or_else(|| {
        MetricQueryError::invalid_query(
            Some("dataset".to_string()),
            "model must declare at least one dataset",
            json!({"reason": "invalid_model"}),
        )
    })?;
    let map = stage1_validate_structure(request)?;
    check_count_guardrails(map)?;
    let shapes = stage2_validate_shapes(map)?;
    let resolved = stage3_resolve_names(dataset, map, &shapes)?;
    let filters = validate_filters_values(dataset, &resolved.filters)?;
    let (sort, limit) = validate_sort_and_limit(
        dataset,
        &resolved,
        map,
        model.trust.default_limit,
        model.trust.max_limit,
        shapes.limit,
    )?;

    let time_window = super::time::resolve_time_window(model, dataset, map, &resolved.metrics)?;
    Ok(ValidatedQuery {
        dimensions: resolved.dimensions,
        metrics: resolved.metrics,
        filters,
        sort,
        limit,
        time_window,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_guardrail_precedes_name_resolution() {
        let model = crate::semantic::parse_model(
            "name: t\ndatasets:\n  - name: d\n    source: d\n    primary_key: [f1]\n    fields:\n      - {name: f1, expression: f1, datatype: string}\n    metrics:\n      - {name: m1, label: M1, expression: COUNT(*)}\n",
        )
        .unwrap();
        let req = json!({"metrics": ["u1","u2","u3","u4","u5","u6"]});
        let err = validate_query_params(&model, &req).unwrap_err();
        assert_eq!(err.code_str(), "E_INVALID_QUERY");
        assert_eq!(err.details()["reason"], json!("max_metrics_exceeded"));
    }
}
