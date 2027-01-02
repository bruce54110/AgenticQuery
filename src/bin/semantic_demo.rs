use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use agentic_query::semantic::metric_query::{
    MetricQueryResult, execute_metric_query, load_csv_dataset,
};
use agentic_query::semantic::{ModelFile, ModelSpecError, parse_model};
use clap::Parser;
use serde::Serialize;
use serde_json::{Value, json};

/// 本地演示命令行参数：模型 YAML、CSV 数据源与查询 JSON（内联文本或文件路径）。
#[derive(Debug, clap::Parser)]
#[command(
    name = "semantic-demo",
    disable_help_flag = true,
    disable_version_flag = true
)]
struct DemoArgs {
    /// 语义模型 YAML 文件路径。
    #[arg(long)]
    model: PathBuf,
    /// 订单 CSV 数据文件路径（含表头）。
    #[arg(long)]
    csv: PathBuf,
    /// 查询参数：以 `{` 开头视为 JSON 字符串，否则视为查询 JSON 文件路径。
    #[arg(long)]
    query: String,
    /// 维表 CSV 映射（可重复传入）：<维表逻辑数据集名>=<CSV文件路径>。
    #[arg(long = "dim-csv", value_name = "DATASET=PATH")]
    dim_csv: Vec<String>,
}

/// 命令行边界内部错误载体（由适配层统一转换为对外 JSON 输出结构）。
struct CliFailure {
    code: String,
    message: String,
    details: Value,
}

/// 保证 `details` 为 JSON 对象（缺失或非对象时归一为 `{}`）。
fn ensure_object_details(details: &Value) -> Value {
    if details.is_object() {
        details.clone()
    } else {
        json!({})
    }
}

impl From<ModelSpecError> for CliFailure {
    /// 从 01 模型错误透传原生错误码与详情（不丢失模型解析/配置错误分类）。
    fn from(err: ModelSpecError) -> Self {
        Self {
            code: err.code().as_str().to_string(),
            message: err.message().to_string(),
            details: ensure_object_details(err.details()),
        }
    }
}

impl From<agentic_query::semantic::metric_query::MetricQueryError> for CliFailure {
    /// 从指标查询领域错误透传 13 个稳定错误码之一与详情对象。
    fn from(err: agentic_query::semantic::metric_query::MetricQueryError) -> Self {
        Self {
            code: err.code_str().to_string(),
            message: err.message().to_string(),
            details: ensure_object_details(err.details()),
        }
    }
}

/// 构造参数解析/查询 JSON/文件参数类失败的内部错误（固定 E_INVALID_QUERY 与 details.reason）。
fn cli_arg_err(reason: &str, message: impl Into<String>) -> CliFailure {
    CliFailure {
        code: "E_INVALID_QUERY".to_string(),
        message: message.into(),
        details: json!({"reason": reason}),
    }
}

/// 对外序列化错误对象（含规格要求的 code/message/details 与宪章 I 要求的 retryable 标志）。
#[derive(Serialize)]
struct CliErrorBody {
    code: String,
    message: String,
    details: Value,
    retryable: bool,
}

/// 读取并解析模型 YAML 文件（文件 IO 错误映射为 MODEL_PARSE_ERROR + model_file_io）。
fn load_model_from_path(path: &Path) -> Result<ModelFile, CliFailure> {
    let text = std::fs::read_to_string(path).map_err(|e| CliFailure {
        code: "MODEL_PARSE_ERROR".to_string(),
        message: format!("failed to read model file: {e}"),
        details: json!({"reason": "model_file_io"}),
    })?;
    parse_model(&text).map_err(CliFailure::from)
}

/// 解析 `--query` 参数：trim 后首字符为 `{` 按内联 JSON 解析，否则按文件路径读取后解析。
fn parse_query_arg(query_arg: &str) -> Result<Value, CliFailure> {
    let trimmed = query_arg.trim();
    let text = if trimmed.starts_with('{') {
        trimmed.to_string()
    } else {
        std::fs::read_to_string(query_arg).map_err(|e| CliFailure {
            code: "E_INVALID_QUERY".to_string(),
            message: format!("failed to read query file: {e}"),
            details: json!({"reason": "query_file_io"}),
        })?
    };
    serde_json::from_str::<Value>(&text).map_err(|e| CliFailure {
        code: "E_INVALID_QUERY".to_string(),
        message: format!("query parameter is not valid JSON: {e}"),
        details: json!({"reason": "query_json_invalid"}),
    })
}

/// 解析并校验 `--dim-csv` 原始字符串列表为按维表逻辑名升序排序的 `(维表下标, CSV路径)` 列表。
///
/// 只按第一个 `=` 切分，保证文件路径含 `=` 时完整保留；在任何 CSV 文件读取前完成格式/重复/归属校验。
fn parse_dim_csv_bindings(
    raw_list: &[String],
    model: &ModelFile,
) -> Result<Vec<(usize, PathBuf)>, CliFailure> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut parsed: Vec<(usize, String, PathBuf)> = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        let Some((key, path_str)) = raw.split_once('=') else {
            return Err(CliFailure {
                code: "E_INVALID_QUERY".to_string(),
                message: format!("invalid --dim-csv '{raw}', expected DATASET=PATH"),
                details: serde_json::json!({"reason": "dim_csv_invalid_format"}),
            });
        };
        if key.is_empty() || key.trim() != key || path_str.is_empty() {
            return Err(CliFailure {
                code: "E_INVALID_QUERY".to_string(),
                message: "invalid --dim-csv format, expected non-empty DATASET=PATH without key whitespace".to_string(),
                details: serde_json::json!({"reason": "dim_csv_invalid_format"}),
            });
        }
        if !seen.insert(key) {
            return Err(CliFailure {
                code: "E_INVALID_QUERY".to_string(),
                message: format!("duplicate --dim-csv key '{key}'"),
                details: serde_json::json!({"reason": "dim_csv_invalid_format", "dataset": key}),
            });
        }
        let ds_idx = model
            .datasets
            .iter()
            .position(|ds| ds.name == key)
            .filter(|i| *i != 0);
        let Some(idx) = ds_idx else {
            return Err(CliFailure {
                code: "E_INVALID_QUERY".to_string(),
                message: format!(
                    "--dim-csv dataset '{key}' must be a declared non-main dimension dataset"
                ),
                details: serde_json::json!({"reason": "unknown_demo_dataset", "dataset": key}),
            });
        };
        parsed.push((idx, key.to_string(), PathBuf::from(path_str)));
    }
    parsed.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(parsed
        .into_iter()
        .map(|(idx, _, path)| (idx, path))
        .collect())
}

/// 按固定流水线执行：模型 → 查询 JSON → --dim-csv 校验 → 主表 CSV → 维表 CSV（按名升序） → 统一查询入口。
fn run(args: DemoArgs) -> Result<MetricQueryResult, CliFailure> {
    let model = load_model_from_path(&args.model)?;
    let query_json = parse_query_arg(&args.query)?;
    let dim_bindings = parse_dim_csv_bindings(&args.dim_csv, &model)?;

    let conn = duckdb::Connection::open_in_memory().map_err(|e| CliFailure {
        code: "QUERY_EXECUTION_FAILED".to_string(),
        message: format!("failed to open in-memory engine: {e}"),
        details: json!({"reason": "connection_init_failed"}),
    })?;
    conn.execute_batch("SET memory_limit = '512MB'; SET threads = 4;")
        .map_err(|e| CliFailure {
            code: "QUERY_EXECUTION_FAILED".to_string(),
            message: format!("failed to configure engine resource limits: {e}"),
            details: json!({"reason": "connection_init_failed"}),
        })?;

    let dataset = model.datasets.first().ok_or_else(|| CliFailure {
        code: "INVALID_MODEL_CONFIG".to_string(),
        message: "model has no datasets".to_string(),
        details: json!({}),
    })?;
    load_csv_dataset(&conn, dataset, &args.csv).map_err(CliFailure::from)?;
    for (ds_idx, path) in &dim_bindings {
        load_csv_dataset(&conn, &model.datasets[*ds_idx], path).map_err(CliFailure::from)?;
    }
    execute_metric_query(&conn, &model, &query_json).map_err(CliFailure::from)
}

/// 程序入口：解析 CLI 参数并执行演示，统一向标准输出打印单个 JSON 并返回约定退出码。
fn main() -> ExitCode {
    let args_result = DemoArgs::try_parse();
    let result = match args_result {
        Ok(args) => run(args),
        Err(err) => Err(cli_arg_err("cli_arguments", err.to_string())),
    };

    match result {
        Ok(value) => match serde_json::to_string_pretty(&value) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                let fb = serde_json::json!({"code":"E_INVALID_QUERY","message":format!("result serialization failed: {err}"),"details":{},"retryable":false});
                println!("{fb}");
                ExitCode::from(2)
            }
        },
        Err(failure) => {
            let body = CliErrorBody {
                code: failure.code,
                message: failure.message,
                details: failure.details,
                retryable: false,
            };
            match serde_json::to_string(&body) {
                Ok(text) => println!("{text}"),
                Err(err) => println!(
                    "{}",
                    serde_json::json!({
                        "code": "E_INVALID_QUERY",
                        "message": format!("error payload serialization failed: {err}"),
                        "details": {},
                        "retryable": false
                    })
                ),
            }
            ExitCode::from(2)
        }
    }
}
