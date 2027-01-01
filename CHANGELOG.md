# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- DuckDB query-execution errors on a connection are now uniformly reported with `code = QUERY_EXECUTION_FAILED` (`retryable = false`, exit code `1`) and `message` equal to `duckdb::Error`'s own message text (password-redacted only); `TABLE_NOT_FOUND` remains in the error schema as a reserved code.

### Added

- Initial `agentic-query` Rust crate and CLI with self-designed JSON query DSL (`QueryDsl`).
- In-process DuckDB 2.0+ (`bundled`) integration using only the official `mysql` extension.
- Read-only MySQL attachment via temporary `CREATE TEMPORARY SECRET` and `ATTACH ... READ_ONLY`.
- Strict DSL validation with JSON path error messages, `dsl-schema` self-description command, and parameterized SQL execution.
- Interactive `session` subcommand for long-lived MySQL querying over NDJSON stdin/stdout: initializes the datasource connection pool once (`max_size(1)`), mounts MySQL read-only under catalog `mysql_db` with a non-persistent `TEMPORARY` secret, reuses it across queries, isolates per-request errors without terminating the session, and exits cleanly (`0`) on `quit`/`exit`/`{"action":"quit"}` or EOF. This is a backwards-compatible addition; `search` and `dsl-schema` contracts are unchanged.
