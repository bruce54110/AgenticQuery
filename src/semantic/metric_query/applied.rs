use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::semantic::{FilterOpKind, FilterParam, ModelFile};

use super::request::ValidatedQuery;

/// 时间口径回显子结构（仅在本次实际注入时间过滤时出现）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppliedTime {
    /// 请求自然日起始日期（含当日，格式 `YYYY-MM-DD`）。
    pub start_date: String,
    /// 请求自然日结束日期（含当日，格式 `YYYY-MM-DD`）。
    pub end_date: String,
    /// 数据集逻辑名到实际选用时间字段逻辑名的映射（单事实也保持 map 形态）。
    pub by_dataset: BTreeMap<String, String>,
}

/// 统一指标查询成功结果附带的实际生效口径回显。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppliedMetadata {
    /// 请求指标 key 到业务展示标签 `label` 的映射。
    pub metrics: BTreeMap<String, String>,
    /// 请求逻辑维度名列表（顺序与请求 `dimensions` 一致）。
    pub dimensions: Vec<String>,
    /// 实际生效的时间窗信息；未注入时间过滤时为显式 `null`（不加 skip_serializing_if）。
    pub time: Option<AppliedTime>,
    /// 模型 `trust.fixed_filters` 的确定性逻辑摘要列表（不含请求 filter 或内部 policy 条件）。
    pub fixed_filters_summary: Vec<String>,
    /// 本次实际生效的返回行数上限。
    pub limit: i64,
}

/// 渲染摘要中的标量常量：布尔与数字用原字面文本，字符串用单引号包裹并把内嵌 `'` 双写。
fn format_scalar_text(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("'{}'", s.replace('\'', "''")),
        other => other.to_string(),
    }
}

/// 把模型 `trust.fixed_filters` 中的单条过滤条件格式化为确定的逻辑摘要文本。
/// 把模型 `trust.fixed_filters` 中的单条过滤条件按固定 8 分支格式化为确定的逻辑摘要文本。
fn format_filter_summary(param: &FilterParam) -> String {
    let scalar = || format_scalar_text(&param.value);
    match param.op {
        FilterOpKind::Eq => format!("{} = {}", param.field, scalar()),
        FilterOpKind::Ne => format!("{} != {}", param.field, scalar()),
        FilterOpKind::Gt => format!("{} > {}", param.field, scalar()),
        FilterOpKind::Gte => format!("{} >= {}", param.field, scalar()),
        FilterOpKind::Lt => format!("{} < {}", param.field, scalar()),
        FilterOpKind::Lte => format!("{} <= {}", param.field, scalar()),
        FilterOpKind::In => {
            let items: Vec<String> = param
                .value
                .as_array()
                .map(|arr| arr.iter().map(format_scalar_text).collect())
                .unwrap_or_default();
            format!("{} in ({})", param.field, items.join(", "))
        }
        FilterOpKind::IsNull => format!("{} is null", param.field),
    }
}

/// 根据校验后的查询与模型组装完整 `applied` 口径回显（仅逻辑名与业务标签，不含物理路径）。
pub(crate) fn build_applied(model: &ModelFile, validated: &ValidatedQuery) -> AppliedMetadata {
    let summary: Vec<String> = model
        .trust
        .fixed_filters
        .iter()
        .map(format_filter_summary)
        .collect();

    let Some(dataset) = model.datasets.first() else {
        return AppliedMetadata {
            metrics: BTreeMap::new(),
            dimensions: Vec::new(),
            time: None,
            fixed_filters_summary: summary,
            limit: validated.limit,
        };
    };

    let mut metrics = BTreeMap::new();
    for &idx in &validated.metrics {
        if let Some(m) = dataset.metrics.get(idx) {
            metrics.insert(m.name.clone(), m.label.clone());
        }
    }
    let dimensions: Vec<String> = validated
        .dimensions
        .iter()
        .filter_map(|&idx| dataset.fields.get(idx).map(|f| f.name.clone()))
        .collect();
    let time = validated.time_window.as_ref().map(|w| AppliedTime {
        start_date: w.start_date.clone(),
        end_date: w.end_date.clone(),
        by_dataset: BTreeMap::from([(dataset.name.clone(), w.time_field_name.clone())]),
    });

    AppliedMetadata {
        metrics,
        dimensions,
        time,
        fixed_filters_summary: summary,
        limit: validated.limit,
    }
}
