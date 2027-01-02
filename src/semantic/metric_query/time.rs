use chrono::{Datelike, NaiveDate};
use serde_json::{Map, Value, json};

use crate::semantic::{DataType, DatasetDef, ModelFile};

use super::error::MetricQueryError;

const DATE_STR_LEN: usize = 10;
const MAX_BOUND_YEAR: i32 = 9_999;

/// 一次查询在目标主事实数据集上解析出的时间窗口与时间轴信息（内部使用）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TimeWindow {
    /// 请求自然日起始日期字符串（含当日）。
    pub start_date: String,
    /// 请求自然日结束日期字符串（含当日）。
    pub end_date: String,
    /// 左闭起始边界墙上时间字符串（`start 00:00:00`）。
    pub start_bound: String,
    /// 右开排他边界墙上时间字符串（`(end+1日) 00:00:00`）。
    pub end_exclusive_bound: String,
    /// 选定时间字段在 `datasets[0].fields` 中的下标。
    pub time_field_index: usize,
    /// 选定时间字段的逻辑名（仅逻辑名，用于回显）。
    pub time_field_name: String,
}

/// 校验严格 10 字符 `YYYY-MM-DD` 词法格式与真实公历日期（拒绝 2026-1-5、2026-02-30 等）。
fn parse_strict_date(raw: &str, path: &str) -> Result<NaiveDate, MetricQueryError> {
    let bytes = raw.as_bytes();
    let lexical_ok = bytes.len() == DATE_STR_LEN
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !lexical_ok {
        return Err(MetricQueryError::time_invalid(
            Some(path.to_string()),
            "date must use strict YYYY-MM-DD format",
            json!({"reason": "invalid_date_format"}),
        ));
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
        MetricQueryError::time_invalid(
            Some(path.to_string()),
            "date is not a valid calendar date",
            json!({"reason": "invalid_calendar_date"}),
        )
    })
}

/// 解析 `time_range` 对象的结构与日期边界，返回起止原字符串、两个墙上时间边界和含首尾自然日天数。
fn parse_time_range(
    value: &Value,
) -> Result<(String, String, String, String, i64), MetricQueryError> {
    let obj = value.as_object().ok_or_else(|| {
        MetricQueryError::time_invalid(
            Some("time_range".to_string()),
            "time_range must be an object with start and end",
            json!({"reason": "invalid_time_range_object"}),
        )
    })?;
    let keys_ok = obj.len() == 2 && obj.contains_key("start") && obj.contains_key("end");
    if !keys_ok {
        return Err(MetricQueryError::time_invalid(
            Some("time_range".to_string()),
            "time_range only allows keys start and end",
            json!({"reason": "invalid_time_range_keys"}),
        ));
    }
    let start_raw = obj.get("start").and_then(Value::as_str).ok_or_else(|| {
        MetricQueryError::time_invalid(
            Some("time_range.start".to_string()),
            "time_range.start must be a YYYY-MM-DD string",
            json!({"reason": "invalid_date_format"}),
        )
    })?;
    let end_raw = obj.get("end").and_then(Value::as_str).ok_or_else(|| {
        MetricQueryError::time_invalid(
            Some("time_range.end".to_string()),
            "time_range.end must be a YYYY-MM-DD string",
            json!({"reason": "invalid_date_format"}),
        )
    })?;
    let start = parse_strict_date(start_raw, "time_range.start")?;
    let end = parse_strict_date(end_raw, "time_range.end")?;
    if start > end {
        return Err(MetricQueryError::time_invalid(
            Some("time_range".to_string()),
            "time_range.start must be <= time_range.end",
            json!({"reason": "start_after_end"}),
        ));
    }
    let exclusive_date = end.succ_opt().ok_or_else(|| {
        MetricQueryError::time_invalid(
            Some("time_range.end".to_string()),
            "exclusive end date overflow",
            json!({"reason": "exclusive_year_overflow"}),
        )
    })?;
    if exclusive_date.year() > MAX_BOUND_YEAR || exclusive_date.year() < 0 {
        return Err(MetricQueryError::time_invalid(
            Some("time_range.end".to_string()),
            "exclusive end date exceeds four-digit year range",
            json!({"reason": "exclusive_year_overflow"}),
        ));
    }
    let span_days = (end - start).num_days() + 1;
    let start_bound = format!("{start_raw} 00:00:00");
    let end_exclusive_bound = format!(
        "{:04}-{:02}-{:02} 00:00:00",
        exclusive_date.year(),
        exclusive_date.month(),
        exclusive_date.day()
    );
    Ok((
        start_raw.to_string(),
        end_raw.to_string(),
        start_bound,
        end_exclusive_bound,
        span_days,
    ))
}

/// 校验请求显式指定的 `time_field`（必须存在、exposed=true 且 datatype=timestamp）。
fn explicit_time_field(
    dataset: &DatasetDef,
    name: &str,
) -> Result<(usize, String), MetricQueryError> {
    let idx = dataset
        .fields
        .iter()
        .position(|f| f.name == name)
        .ok_or_else(|| {
            MetricQueryError::name_not_found(
                Some("time_field".to_string()),
                format!("time_field '{name}' is not declared on target dataset"),
                json!({"field": name}),
            )
        })?;
    let field = &dataset.fields[idx];
    if !field.exposed {
        return Err(MetricQueryError::field_not_exposed(
            Some("time_field".to_string()),
            name,
        ));
    }
    if field.datatype != DataType::Timestamp {
        return Err(MetricQueryError::invalid_query(
            Some("time_field".to_string()),
            "time_field must be a field with datatype timestamp",
            json!({"reason": "time_field_not_timestamp"}),
        ));
    }
    Ok((idx, field.name.clone()))
}

/// 校验内部默认链选出的时间字段（按 Q1 允许 exposed=false，但必须是 timestamp 类型）。
fn internal_default_time_field(
    dataset: &DatasetDef,
    name: &str,
) -> Result<(usize, String), MetricQueryError> {
    let idx = dataset
        .fields
        .iter()
        .position(|f| f.name == name)
        .ok_or_else(|| {
            MetricQueryError::time_field_required(json!({"reason": "default_time_field_missing"}))
        })?;
    if dataset.fields[idx].datatype != DataType::Timestamp {
        return Err(MetricQueryError::invalid_query(
            Some("time_field".to_string()),
            "resolved default time field must be timestamp type",
            json!({"reason": "time_field_not_timestamp"}),
        ));
    }
    Ok((idx, dataset.fields[idx].name.clone()))
}

/// 按 Q2 优先级选择时间字段：显式 > 指标共同默认 > 冲突/部分缺失拒绝 > dataset.time_field / primary_time_field 回退。
fn select_time_field(
    model: &ModelFile,
    dataset: &DatasetDef,
    request_map: &Map<String, Value>,
    metric_indices: &[usize],
) -> Result<(usize, String), MetricQueryError> {
    if let Some(v) = request_map.get("time_field") {
        let name = v.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
            MetricQueryError::invalid_query(
                Some("time_field".to_string()),
                "time_field must be a non-empty string",
                json!({}),
            )
        })?;
        return explicit_time_field(dataset, name);
    }

    let defaults: Vec<Option<&str>> = metric_indices
        .iter()
        .map(|&idx| {
            dataset
                .metrics
                .get(idx)
                .and_then(|m| m.time_field.as_deref())
        })
        .collect();
    let all_same_some = !defaults.is_empty()
        && defaults.iter().all(|d| d.is_some())
        && defaults.iter().all(|d| *d == defaults[0]);
    if all_same_some && let Some(Some(name)) = defaults.first().copied() {
        return internal_default_time_field(dataset, name);
    }

    let all_none = !defaults.is_empty() && defaults.iter().all(|d| d.is_none());
    if all_none {
        if let Some(name) = dataset.time_field.as_deref() {
            return internal_default_time_field(dataset, name);
        }
        if let Some(name) = model.trust.primary_time_field.as_deref() {
            return internal_default_time_field(dataset, name);
        }
        return Err(MetricQueryError::time_field_required(json!({
            "reason": "no_default_time_field"
        })));
    }

    Err(MetricQueryError::time_field_ambiguous(json!({
        "reason": "conflicting_or_partial_metric_time_field"
    })))
}

/// 解析时间窗与时间轴优先级（在 02 参数与护栏规则之后调用）：
/// 先验 `trust.timezone` 白名单，再处理 `time_range` 缺省/必填/格式/跨度，最后选择时间字段。
pub(crate) fn resolve_time_window(
    model: &ModelFile,
    dataset: &DatasetDef,
    request_map: &Map<String, Value>,
    metric_indices: &[usize],
) -> Result<Option<TimeWindow>, MetricQueryError> {
    if model.trust.timezone != "Asia/Shanghai" && model.trust.timezone != "UTC" {
        return Err(MetricQueryError::invalid_query(
            Some("trust.timezone".to_string()),
            "trust.timezone must be Asia/Shanghai or UTC",
            json!({"reason": "unsupported_timezone"}),
        ));
    }

    let Some(tr_val) = request_map.get("time_range") else {
        if model.trust.require_time_range {
            return Err(MetricQueryError::time_required(
                Some("time_range".to_string()),
                "model trust.require_time_range requires time_range",
                json!({"reason": "require_time_range"}),
            ));
        }
        if request_map.get("time_field").is_some() {
            return Err(MetricQueryError::invalid_query(
                Some("time_field".to_string()),
                "time_field must be used together with time_range",
                json!({"reason": "time_field_without_range"}),
            ));
        }
        return Ok(None);
    };

    let (start_date, end_date, start_bound, end_exclusive_bound, span_days) =
        parse_time_range(tr_val)?;
    if span_days > model.trust.max_time_span_days {
        return Err(MetricQueryError::time_span_exceeded(
            span_days,
            model.trust.max_time_span_days,
        ));
    }
    let (time_field_index, time_field_name) =
        select_time_field(model, dataset, request_map, metric_indices)?;
    Ok(Some(TimeWindow {
        start_date,
        end_date,
        start_bound,
        end_exclusive_bound,
        time_field_index,
        time_field_name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_date_parsing_accepts_leap_and_rejects_bad_calendar_or_format() {
        assert!(parse_strict_date("2028-02-29", "time_range.start").is_ok());
        assert!(parse_strict_date("2026-02-29", "time_range.start").is_err());
        assert!(parse_strict_date("2026-02-30", "time_range.start").is_err());
        assert!(parse_strict_date("2026-1-05", "time_range.start").is_err());
        assert!(parse_strict_date("2026/01/05", "time_range.start").is_err());
    }
}
