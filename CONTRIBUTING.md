# Contributing to AgenticQuery

Thanks for considering contributing!

## Development Setup

- Rust: latest stable toolchain via `rustup` (see `rust-toolchain.toml`).
- First build compiles DuckDB from bundled C++ source (`features = ["bundled"]`), which can take several minutes.

## Quality Gates (required before submitting a PR)

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo doc --no-deps
```

## Testing & TDD Rules

- New core logic must be test-first: write a failing test, then implement until it passes.
- Never mock DuckDB engine behavior. Query/compilation behavior is tested against real in-process `duckdb::Connection` instances.
- MySQL end-to-end tests in `tests/mysql_e2e.rs` run when `AI_SEARCH_MYSQL_TEST_*` environment variables are set, and skip cleanly otherwise.

## Commit Messages

Use [Conventional Commits](https://www.conventionalcommits.org/), e.g. `feat: add filter operator`, `fix: escape LIKE backslash`, `docs: clarify DSL limits`.

## License

By contributing, you agree your contributions are licensed under the Apache License, Version 2.0 (see `LICENSE`).
