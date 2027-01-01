//! Command-line argument parsing and subcommand dispatch.

pub(crate) mod error;
mod search;
pub mod session;

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::config::MySqlConnectionConfig;
use crate::dsl::dsl_schema;
use crate::error::{ErrorCode, QueryError};
use crate::model::{ErrorBody, ErrorResponse};
use crate::query::generate_query_id;

pub(crate) use search::SearchArgs;

#[derive(Debug, Parser)]
#[command(
    name = "agentic-query",
    version,
    about = "Agent-friendly DSL search CLI over MySQL via DuckDB mysql extension"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print the JSON Schema of the QueryDsl search parameter format.
    DslSchema,
    /// Execute a single JSON DSL search against a MySQL table (read-only).
    Search(Box<SearchArgs>),
    /// Start a persistent interactive session reading NDJSON lines from stdin.
    Session(Box<SessionArgs>),
}

#[derive(Debug, clap::Args)]
struct SessionArgs {
    #[command(flatten)]
    connection: ConnectionArgs,
}

#[derive(Debug, Clone, clap::Args)]
pub struct ConnectionArgs {
    #[arg(long = "host")]
    pub host: Option<String>,
    #[arg(long = "port")]
    pub port: Option<u16>,
    #[arg(long = "user")]
    pub user: Option<String>,
    #[arg(long = "database")]
    pub database: Option<String>,
    #[arg(long = "password-env", default_value = "AI_SEARCH_MYSQL_PASSWORD")]
    pub password_env: String,
    #[arg(long = "memory-limit", default_value = "512MB")]
    pub memory_limit: String,
    #[arg(long = "threads", default_value_t = 4)]
    pub threads: u32,
    #[arg(long = "mysql-extension-path")]
    pub mysql_extension_path: Option<String>,
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

impl ConnectionArgs {
    pub(crate) fn to_config(&self) -> Result<MySqlConnectionConfig, &'static str> {
        let user = self
            .user
            .clone()
            .or_else(|| std::env::var("MYSQL_USER").ok())
            .filter(|s| !s.is_empty())
            .ok_or("missing MySQL user: pass --user or set MYSQL_USER")?;
        let database = self
            .database
            .clone()
            .or_else(|| std::env::var("MYSQL_DATABASE").ok())
            .filter(|s| !s.is_empty())
            .ok_or("missing MySQL database: pass --database or set MYSQL_DATABASE")?;
        let host = self
            .host
            .clone()
            .unwrap_or_else(|| env_or("MYSQL_HOST", "127.0.0.1"));
        let port = self.port.unwrap_or_else(|| {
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
            MySqlConnectionConfig::resolve_password(&self.password_env),
        );
        cfg.memory_limit = self.memory_limit.clone();
        cfg.threads = self.threads;
        cfg.mysql_extension_path = self.mysql_extension_path.clone();
        Ok(cfg)
    }
}

pub(crate) fn write_json_to_stdout<T: serde::Serialize>(value: &T) {
    let mut out = std::io::stdout().lock();
    let mut buf = serde_json::to_vec(value).unwrap_or_else(|_| b"{\"schema_version\":\"1.0\",\"query_id\":\"q_fallback\",\"error\":{\"code\":\"QUERY_EXECUTION_FAILED\",\"message\":\"serialization failed\",\"retryable\":false}}".to_vec());
    buf.push(b'\n');
    let _ = out.write_all(&buf);
    let _ = out.flush();
}

pub(crate) fn emit_error(
    code: ErrorCode,
    message: impl Into<String>,
    retryable: bool,
    query_id: String,
) -> ExitCode {
    write_json_to_stdout(&ErrorResponse {
        schema_version: "1.0".to_string(),
        query_id,
        error: ErrorBody {
            code,
            message: message.into(),
            retryable,
        },
    });
    ExitCode::from(code.exit_code())
}

pub(crate) fn emit_query_error(err: &QueryError, query_id: String) -> ExitCode {
    emit_error(err.code, err.message.clone(), err.retryable, query_id)
}

pub fn run() -> ExitCode {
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
        Commands::Search(args) => search::run_search(*args),
        Commands::Session(args) => run_session_command(*args),
    }
}

fn run_session_command(args: SessionArgs) -> ExitCode {
    let qid = generate_query_id();
    let cfg = match args.connection.to_config() {
        Ok(c) => c,
        Err(msg) => return emit_error(ErrorCode::InvalidArgument, msg, false, qid),
    };
    if let Err(e) = cfg.validate() {
        return emit_query_error(&e, qid);
    }
    match crate::datasource::mysql_source::build_mysql_pool(&cfg) {
        Ok(pool) => {
            let show_prompt = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let code = session::run_session(
                &pool,
                &cfg,
                std::io::stdin().lock(),
                &mut std::io::stdout().lock(),
                show_prompt,
            );
            ExitCode::from(code)
        }
        Err(de) => {
            let resp = error::to_error_response(&error::CliError::from(de), qid, &cfg.password);
            let exit = ExitCode::from(resp.error.code.exit_code());
            write_json_to_stdout(&resp);
            exit
        }
    }
}
