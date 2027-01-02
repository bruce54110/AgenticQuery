use duckdb::types::ValueRef;
use serde_json::Value;

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECS_PER_DAY: i64 = 86_400;

/// 由自 1970-01-01 起的天数换算公历年月日（纯算术 Howard Hinnant 算法，无外部日期库依赖）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// 把二进制字节编码为小写十六进制字符串（供 BLOB/GEOMETRY 文本表示）。
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 通用 DuckDB ValueRef → JSON 转换（Decimal 保留字符串、Timestamp 输出 RFC3339 UTC 格式），
/// 供 engine、datasource 与语义查询模块共用，避免各业务子模块复制维护类型分发表。
pub(crate) fn value_ref_to_json(v: ValueRef<'_>) -> Value {
    use serde_json::json;
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => json!(b),
        ValueRef::TinyInt(n) => json!(n),
        ValueRef::SmallInt(n) => json!(n),
        ValueRef::Int(n) => json!(n),
        ValueRef::BigInt(n) => json!(n),
        ValueRef::UTinyInt(n) => json!(n),
        ValueRef::USmallInt(n) => json!(n),
        ValueRef::UInt(n) => json!(n),
        ValueRef::UBigInt(n) => json!(n),
        ValueRef::HugeInt(n) => {
            if let Ok(v) = i64::try_from(n) {
                json!(v)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::UHugeInt(n) => {
            if let Ok(v) = u64::try_from(n) {
                json!(v)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Float(n) => {
            if n.is_finite() {
                json!(n as f64)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Double(n) => {
            if n.is_finite() {
                json!(n)
            } else {
                json!(n.to_string())
            }
        }
        ValueRef::Decimal(d) => json!(d.to_string()),
        ValueRef::Text(bytes) => json!(String::from_utf8_lossy(bytes)),
        ValueRef::Blob(bytes) | ValueRef::Geometry(bytes) => {
            json!(format!("0x{}", hex_encode(bytes)))
        }
        ValueRef::Date32(days) => {
            let (y, m, d) = civil_from_days(i64::from(days));
            json!(format!("{y:04}-{m:02}-{d:02}"))
        }
        ValueRef::Timestamp(unit, val) => {
            let micros = unit.to_micros(val);
            let secs = micros.div_euclid(1_000_000);
            let frac = micros.rem_euclid(1_000_000);
            let days = secs.div_euclid(86_400);
            let sod = secs.rem_euclid(86_400);
            let (y, mo, da) = civil_from_days(days);
            let hh = sod / 3600;
            let mm = (sod % 3600) / 60;
            let ss = sod % 60;
            if frac == 0 {
                json!(format!("{y:04}-{mo:02}-{da:02}T{hh:02}:{mm:02}:{ss:02}Z"))
            } else {
                json!(format!(
                    "{y:04}-{mo:02}-{da:02}T{hh:02}:{mm:02}:{ss:02}.{frac:06}Z"
                ))
            }
        }
        ValueRef::Time64(unit, val) => json!(format!("{} micros", unit.to_micros(val))),
        ValueRef::Interval {
            months,
            days,
            nanos,
        } => json!(format!("{months}m {days}d {nanos}ns")),
        other => json!(format!("{other:?}")),
    }
}

/// 把自纪元起的微秒数按 floor 除法拆成无时区偏移的本地时间字符串 YYYY-MM-DD HH:MM:SS；
/// 存在非零小数微秒时去掉末尾零后保留小数部分，供 02 时间戳维度列输出契约使用。
pub(crate) fn timestamp_micros_to_local_string(micros: i64) -> String {
    let secs = micros.div_euclid(MICROS_PER_SECOND);
    let frac = micros.rem_euclid(MICROS_PER_SECOND);
    let days = secs.div_euclid(SECS_PER_DAY);
    let sod = secs.rem_euclid(SECS_PER_DAY);
    let (y, mo, da) = civil_from_days(days);
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    if frac == 0 {
        format!("{y:04}-{mo:02}-{da:02} {hh:02}:{mm:02}:{ss:02}")
    } else {
        let frac_str = format!("{frac:06}");
        let trimmed = frac_str.trim_end_matches('0');
        format!("{y:04}-{mo:02}-{da:02} {hh:02}:{mm:02}:{ss:02}.{trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_timestamp_string_formats_and_truncates_fraction() {
        assert_eq!(timestamp_micros_to_local_string(0), "1970-01-01 00:00:00");
        assert_eq!(
            timestamp_micros_to_local_string(-1_000_000),
            "1969-12-31 23:59:59"
        );
        assert_eq!(
            timestamp_micros_to_local_string(250_000),
            "1970-01-01 00:00:00.25"
        );
    }

    #[test]
    fn civil_from_days_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(10_957), (2000, 1, 1));
    }
}
