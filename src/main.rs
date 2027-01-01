#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    agentic_query::cli::run()
}
