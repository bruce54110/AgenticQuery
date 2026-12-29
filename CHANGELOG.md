# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Initial `agentic-query` Rust crate and CLI with self-designed JSON query DSL (`QueryDsl`).
- In-process DuckDB 2.0+ (`bundled`) integration using only the official `mysql` extension.
- Read-only MySQL attachment via temporary `CREATE TEMPORARY SECRET` and `ATTACH ... READ_ONLY`.
- Strict DSL validation with JSON path error messages, `dsl-schema` self-description command, and parameterized SQL execution.
