use std::io::Read;
use std::process::ExitCode;

use crate::dsl::parse_query_dsl;
use crate::error::ErrorCode;
use crate::query::{execute_query, generate_query_id, resolve_query_id};

use super::{ConnectionArgs, emit_error, emit_query_error, write_json_to_stdout};

#[derive(Debug, clap::Args)]
pub struct SearchArgs {
    /// Inline JSON DSL query string (mutually exclusive with --query-file).
    #[arg(long = "query")]
    query: Option<String>,
    /// Path to a JSON DSL file, or '-' to read DSL JSON from stdin.
    #[arg(long = "query-file")]
    query_file: Option<String>,
    #[command(flatten)]
    connection: ConnectionArgs,
    #[arg(long = "query-id")]
    query_id: Option<String>,
}

pub(crate) fn run_search(args: SearchArgs) -> ExitCode {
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

    let cfg = match args.connection.to_config() {
        Ok(c) => c,
        Err(msg) => return emit_error(ErrorCode::InvalidArgument, msg, false, qid_fallback),
    };

    match execute_query(&dsl, &cfg, args.query_id.as_deref()) {
        Ok(result) => {
            write_json_to_stdout(&result);
            ExitCode::SUCCESS
        }
        Err(e) => emit_query_error(&e, qid_fallback),
    }
}
