# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- DuckDB query-execution errors on a connection are now uniformly reported with `code = QUERY_EXECUTION_FAILED` (`retryable = false`, exit code `1`) and `message` equal to `duckdb::Error`'s own message text (password-redacted only); `TABLE_NOT_FOUND` remains in the error schema as a reserved code.

### Added

- One-hop dimension joins via qualified `dataset.field` references in dimensions, filters and sort, fact-primary-key row-identity deduplication to prevent fan-out overcounting on dirty dimension rows, pre-execution path/relation/policy checks (`E_NO_PATH`, `AMBIGUOUS_PATH`, `UNSUPPORTED_RELATION`, `POLICY_UNSUPPORTED`), and repeatable `--dim-csv DATASET=PATH` dimension CSV inputs for `semantic-demo`. Existing CLI and public library signatures are unchanged.
- Natural-day time windows (`time_range`), explicit and default time-axis selection (`time_field` with ambiguity/fallback rules), pre-execution query cost guardrails (time span, required time window, metric/dimension counts), `applied` metadata echo on the unified metric query result, and the standalone `semantic-demo` CSV local CLI demo binary. Does not change existing CLI commands or contracts.
- Internal `agentic_query::semantic::metric_query` library module for single-dataset metric query validation, parameter-bound SQL compilation (dry-run) with inner `trust.fixed_filters` and model `policy.dataset_filters` injection, native aggregate `FILTER` semantics, and real DuckDB execution with stable domain error codes. Does not change existing CLI commands or contracts.
- Internal `agentic_query::semantic` library foundation for semantic model YAML loading (safe pre-scan, defaults, embedded `policy` validation) and restricted expression parsing (whitelist AST, static type and cross-reference checks, stable domain error codes with YAML source chains). Does not change existing CLI commands or contracts.
- Initial `agentic-query` Rust crate and CLI with self-designed JSON query DSL (`QueryDsl`).
- In-process DuckDB 2.0+ (`bundled`) integration using only the official `mysql` extension.
- Read-only MySQL attachment via temporary `CREATE TEMPORARY SECRET` and `ATTACH ... READ_ONLY`.
- Strict DSL validation with JSON path error messages, `dsl-schema` self-description command, and parameterized SQL execution.
- Interactive `session` subcommand for long-lived MySQL querying over NDJSON stdin/stdout: initializes the datasource connection pool once (`max_size(1)`), mounts MySQL read-only under catalog `mysql_db` with a non-persistent `TEMPORARY` secret, reuses it across queries, isolates per-request errors without terminating the session, and exits cleanly (`0`) on `quit`/`exit`/`{"action":"quit"}` or EOF. This is a backwards-compatible addition; `search` and `dsl-schema` contracts are unchanged.
