use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::semantic::ModelFile;

use super::error::MetricQueryError;
use super::request::FieldRef;

/// 一跳维表关联计划（已通过合法性校验的唯一关系边与两端列下标）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DimJoinSpec {
    /// 维表数据集在 `model.datasets` 中的下标（非 `0`）。
    pub dataset_index: usize,
    /// 维表逻辑名（`model.datasets[dataset_index].name`）。
    pub dataset_name: String,
    /// SQL 内部表别名（固定 `"dim_<维表逻辑名>"`）。
    pub alias: String,
    /// 主事实侧关联键字段下标列表。
    pub from_columns: Vec<usize>,
    /// 维表侧关联键字段下标列表。
    pub to_columns: Vec<usize>,
}

/// 构造带可选数据集详情的 `E_NAME_NOT_FOUND` 内部辅助错误。
fn field_not_found_err(path: &str, message: String, mut details: Value) -> MetricQueryError {
    if let Some(obj) = details.as_object_mut() {
        obj.entry("field".to_string())
            .or_insert_with(|| json!(message));
    }
    MetricQueryError::name_not_found(Some(path.to_string()), message, details)
}

/// 解析请求字段引用（裸名指主表，限定名指非主表维表），按固定顺序返回精确错误。
pub(crate) fn parse_field_ref(
    model: &ModelFile,
    _main_dataset_index: usize,
    raw: &str,
    path: &str,
) -> Result<FieldRef, MetricQueryError> {
    if !raw.contains('.') {
        return parse_bare_field_ref(model, raw, path);
    }
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
        return Err(MetricQueryError::invalid_query(
            Some(path.to_string()),
            "qualified field reference must be <dataset>.<field> with non-empty parts",
            json!({"reason": "invalid_field_ref"}),
        ));
    }
    parse_qualified_field_ref(model, &parts, raw, path)
}

/// 解析不含点号的裸字段名：只查主事实数据集字段存在性与 `exposed` 权限。
fn parse_bare_field_ref(
    model: &ModelFile,
    raw: &str,
    path: &str,
) -> Result<FieldRef, MetricQueryError> {
    let main_ds = model.datasets.first().ok_or_else(|| {
        MetricQueryError::invalid_query(
            Some("dataset".to_string()),
            "model must declare datasets",
            json!({"reason": "invalid_model"}),
        )
    })?;
    let idx = main_ds
        .fields
        .iter()
        .position(|f| f.name == raw)
        .ok_or_else(|| {
            MetricQueryError::name_not_found(
                Some(path.to_string()),
                format!("field '{raw}' is not declared on target dataset"),
                json!({"field": raw}),
            )
        })?;
    if !main_ds.fields[idx].exposed {
        return Err(MetricQueryError::field_not_exposed(
            Some(path.to_string()),
            raw,
        ));
    }
    Ok(FieldRef {
        dataset_index: 0,
        field_index: idx,
        raw: raw.to_string(),
    })
}

/// 解析已按 `.` 切分为两段的限定字段引用：查前缀数据集、拒绝主表前缀、再查字段存在与权限。
fn parse_qualified_field_ref(
    model: &ModelFile,
    parts: &[&str],
    raw: &str,
    path: &str,
) -> Result<FieldRef, MetricQueryError> {
    let ds_idx = model
        .datasets
        .iter()
        .position(|ds| ds.name.as_str() == parts[0])
        .ok_or_else(|| {
            MetricQueryError::name_not_found(
                Some(path.to_string()),
                format!("dataset '{}' is not declared in model", parts[0]),
                json!({"dataset": parts[0], "field": parts[1]}),
            )
        })?;
    if ds_idx == 0 {
        return Err(MetricQueryError::invalid_query(
            Some(path.to_string()),
            "main fact field must be written without dataset prefix",
            json!({"reason": "self_dataset_prefix"}),
        ));
    }
    let dim_ds = &model.datasets[ds_idx];
    let f_idx = dim_ds
        .fields
        .iter()
        .position(|f| f.name == parts[1])
        .ok_or_else(|| {
            field_not_found_err(
                path,
                format!(
                    "field '{}' is not declared on dataset '{}'",
                    parts[1], parts[0]
                ),
                json!({"dataset": parts[0], "field": parts[1]}),
            )
        })?;
    if !dim_ds.fields[f_idx].exposed {
        return Err(MetricQueryError::field_not_exposed(
            Some(path.to_string()),
            parts[1],
        ));
    }
    Ok(FieldRef {
        dataset_index: ds_idx,
        field_index: f_idx,
        raw: raw.to_string(),
    })
}

/// 按已排序的维表逻辑名集合解析正向一跳关系边为关联计划（支持 many_to_one 与 one_to_one）。
///
/// 分支顺序固定：正向边 0 条按反向边情况报 E_NO_PATH 或 UNSUPPORTED_RELATION，正向边 ≥2 条报
/// AMBIGUOUS_PATH，恰好 1 条时校验关联键列非空、等长、<=16 且属于对应数据集。
pub(crate) fn resolve_join_specs(
    model: &ModelFile,
    required: &BTreeSet<String>,
) -> Result<Vec<DimJoinSpec>, MetricQueryError> {
    let main_ds = model.datasets.first().ok_or_else(|| {
        MetricQueryError::invalid_query(
            Some("dataset".to_string()),
            "model must declare datasets",
            json!({"reason": "invalid_model"}),
        )
    })?;
    let mut specs = Vec::with_capacity(required.len());
    for dname in required {
        let forward: Vec<&crate::semantic::RelationshipDef> = model
            .relationships
            .iter()
            .filter(|r| r.from.as_str() == main_ds.name.as_str() && r.to.as_str() == dname.as_str())
            .collect();
        if forward.is_empty() {
            let reverse_count = model
                .relationships
                .iter()
                .filter(|r| {
                    r.from.as_str() == dname.as_str() && r.to.as_str() == main_ds.name.as_str()
                })
                .count();
            if reverse_count == 0 {
                return Err(MetricQueryError::no_path(dname));
            }
            return Err(MetricQueryError::unsupported_relation(
                dname,
                "reverse_direction_unsupported",
            ));
        }
        if forward.len() > 1 {
            return Err(MetricQueryError::ambiguous_path(dname));
        }
        specs.push(resolve_single_edge_spec(model, main_ds, dname, forward[0])?);
    }
    Ok(specs)
}

/// 校验唯一一条正向关系边的键列映射并生成 `DimJoinSpec`（含下标解析，不用 unwrap）。
fn resolve_single_edge_spec(
    model: &ModelFile,
    main_ds: &crate::semantic::DatasetDef,
    dname: &str,
    rel: &crate::semantic::RelationshipDef,
) -> Result<DimJoinSpec, MetricQueryError> {
    if rel.from_columns.is_empty()
        || rel.to_columns.is_empty()
        || rel.from_columns.len() != rel.to_columns.len()
        || rel.from_columns.len() > 16
    {
        return Err(MetricQueryError::unsupported_relation(
            dname,
            "invalid_join_columns",
        ));
    }
    let ds_idx = model
        .datasets
        .iter()
        .position(|ds| ds.name.as_str() == dname)
        .ok_or_else(|| MetricQueryError::unsupported_relation(dname, "invalid_join_columns"))?;
    let dim_ds = &model.datasets[ds_idx];

    let from_columns: Vec<usize> = rel
        .from_columns
        .iter()
        .map(|name| main_ds.fields.iter().position(|f| f.name.as_str() == name))
        .collect::<Option<Vec<usize>>>()
        .ok_or_else(|| MetricQueryError::unsupported_relation(dname, "invalid_join_columns"))?;
    let to_columns: Vec<usize> = rel
        .to_columns
        .iter()
        .map(|name| dim_ds.fields.iter().position(|f| f.name.as_str() == name))
        .collect::<Option<Vec<usize>>>()
        .ok_or_else(|| MetricQueryError::unsupported_relation(dname, "invalid_join_columns"))?;

    Ok(DimJoinSpec {
        dataset_index: ds_idx,
        dataset_name: dname.to_string(),
        alias: format!("dim_{dname}"),
        from_columns,
        to_columns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::parse_model;

    fn mini_model() -> ModelFile {
        parse_model(
            "name: m\ndatasets:\n  - name: orders\n    source: orders\n    primary_key: [id]\n    fields:\n      - {name: id, expression: id, datatype: string}\n      - {name: pid, expression: pid, datatype: string}\n  - name: products\n    source: products\n    primary_key: [pid]\n    fields:\n      - {name: pid, expression: pid, datatype: string}\n      - {name: category, expression: category, datatype: string}\n",
        )
        .unwrap()
    }

    #[test]
    fn parse_bare_and_qualified_field_refs_succeed() {
        let m = mini_model();
        let bare = parse_field_ref(&m, 0, "pid", "dimensions[0]").unwrap();
        assert_eq!(bare.dataset_index, 0);
        let q = parse_field_ref(&m, 0, "products.category", "dimensions[0]").unwrap();
        assert_eq!(q.dataset_index, 1);
        assert_eq!(q.raw, "products.category");
    }
}
