#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::process::ExitCode;

use agentic_query::config::MySqlConnectionConfig;
use agentic_query::dsl::{dsl_schema, parse_query_dsl};
use agentic_query::error::{ErrorCode, QueryError};
use agentic_query::model::{ErrorBody, ErrorResponse};
use agentic_query::query::{execute_query, generate_query_id, resolve_query_id};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "agentic-query",
    version,
    about = "Agent-friendly DSL search CLI over MySQL via DuckDB mysql extension"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print the JSON Schema of the QueryDsl search parameter format.
    DslSchema,
    /// Execute a single JSON DSL search against a MySQL table (read-only).
    Search(Box<SearchArgs>),
}

#[derive(Debug, clap::Args)]
struct SearchArgs {
    /// Inline JSON DSL query string (mutually exclusive with --query-file).
    #[arg(long = "query")]
    query: Option<String>,
    /// Path to a JSON DSL file, or '-' to read DSL JSON from stdin.
    #[arg(long = "query-file")]
    query_file: Option<String>,
    #[arg(long = "host")]
    host: Option<String>,
    #[arg(long = "port")]
    port: Option<u16>,
    #[arg(long = "user")]
    user: Option<String>,
    #[arg(long = "database")]
    database: Option<String>,
    #[arg(long = "password-env", default_value = "AI_SEARCH_MYSQL_PASSWORD")]
    password_env: String,
    #[arg(long = "memory-limit", default_value = "512MB")]
    memory_limit: String,
    #[arg(long = "threads", default_value_t = 4)]
    threads: u32,
    #[arg(long = "mysql-extension-path")]
    mysql_extension_path: Option<String>,
    #[arg(long = "query-id")]
    query_id: Option<String>,
}

fn write_json_to_stdout<T: serde::Serialize>(value: &T) {
    let mut out = std::io::stdout().lock();
    let mut buf = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"schema_version\":\"1.0\",\"query_id\":\"q_fallback\",\"error\":{\"code\":\"QUERY_EXECUTION_FAILED\",\"message\":\"serialization failed\",\"retryable\":false}}".to_vec());
    buf.push(b'\n');
    let _ = out.write_all(&buf);
    let _ = out.flush();
}

fn emit_error(
    code: ErrorCode,
    message: impl Into<String>,
    retryable: bool,
    query_id: String,
) -> ExitCode {
    let msg = message.into();
    write_json_to_stdout(&ErrorResponse {
        schema_version: "1.0".to_string(),
        query_id,
        error: ErrorBody {
            code,
            message: msg,
            retryable,
        },
    });
    ExitCode::from(code.exit_code())
}

fn emit_query_error(err: &QueryError, query_id: String) -> ExitCode {
    emit_error(err.code, err.message.clone(), err.retryable, query_id)
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn run_search(args: SearchArgs) -> ExitCode {
    let qid_fallback = resolve_query_id(args.query_id.as_deref())
        .ok()
        .unwrap_or_else(generate_query_id);

    let raw_dsl = match (&args.query, &args.query_file) {
        (Some(_), Some(_)) | (None, None) => {
            return emit_error(
                ErrorCode::InvalidArgument,
                "exactly one of --query or --query-file must be provided",
                false,
                qid_fallback,
            );
        }
        (Some(q), None) => q.clone(),
        (None, Some(path)) => {
            if path == "-" {
                let mut buf = String::new();
                match std::io::stdin().read_to_string(&mut buf) {
                    Ok(_) => buf,
                    Err(e) => {
                        return emit_error(
                            ErrorCode::InvalidArgument,
                            format!("failed to read DSL from stdin: {e}"),
                            false,
                            qid_fallback,
                        );
                    }
                }
            } else {
                match std::fs::read_to_string(path) {
                    Ok(s) => s,
                    Err(e) => {
                        return emit_error(
                            ErrorCode::InvalidArgument,
                            format!("failed to read DSL file '{path}': {e}"),
                            false,
                            qid_fallback,
                        );
                    }
                }
            }
        }
    };

    let dsl = match parse_query_dsl(&raw_dsl) {
        Ok(d) => d,
        Err(e) => return emit_query_error(&e, qid_fallback),
    };

    if let Err(e) = resolve_query_id(args.query_id.as_deref()) {
        return emit_query_error(&e, qid_fallback);
    }

    let Some(user) = args
        .user
        .clone()
        .or_else(|| std::env::var("MYSQL_USER").ok())
        .filter(|s| !s.is_empty())
    else {
        return emit_error(
            ErrorCode::InvalidArgument,
            "missing MySQL user: pass --user or set MYSQL_USER",
            false,
            qid_fallback,
        );
    };
    let Some(database) = args
        .database
        .clone()
        .or_else(|| std::env::var("MYSQL_DATABASE").ok())
        .filter(|s| !s.is_empty())
    else {
        return emit_error(
            ErrorCode::InvalidArgument,
            "missing MySQL database: pass --database or set MYSQL_DATABASE",
            false,
            qid_fallback,
        );
    };

    let host = args
        .host
        .clone()
        .unwrap_or_else(|| env_or("MYSQL_HOST", "127.0.0.1"));
    let port = args.port.unwrap_or_else(|| {
        std::env::var("MYSQL_TCP_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(3306)
    });

    let mut cfg = MySqlConnectionConfig::new(
        host,
        port,
        user,
        database,
        MySqlConnectionConfig::resolve_password(&args.password_env),
    );
    cfg.memory_limit = args.memory_limit;
    cfg.threads = args.threads;
    cfg.mysql_extension_path = args.mysql_extension_path;

    match execute_query(&dsl, &cfg, args.query_id.as_deref()) {
        Ok(result) => {
            write_json_to_stdout(&result);
            ExitCode::SUCCESS
        }
        Err(e) => emit_query_error(&e, qid_fallback),
    }
}

fn main() -> ExitCode {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let first_line = e.to_string();
            let brief = first_line
                .lines()
                .next()
                .unwrap_or("invalid arguments")
                .to_string();
            return emit_error(
                ErrorCode::InvalidArgument,
                brief,
                false,
                generate_query_id(),
            );
        }
    };

    match cli.command {
        Commands::DslSchema => {
            let mut out = std::io::stdout().lock();
            let schema = dsl_schema();
            let _ = out.write_all(schema.trim_end_matches('\n').as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        Commands::Search(args) => run_search(*args),
    }
}
