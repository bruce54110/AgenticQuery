# AgenticQuery

面向 AI Agent 的**多数据源查询与分析引擎**方向：**Rust** 实现，以**进程内（in-process）DuckDB** 作为统一的查询执行内核，使用**自研的 JSON 查询 DSL（`QueryDsl`）**编译为参数化 SQL 直接查询底层数据源，并以**标准 MCP（Model Context Protocol）**作为面向 Agent 的对外接口规划。

> **当前状态（v0.1.0）**：代码现阶段已实现 **MySQL 只读查询**的 CLI 工具（包名/二进制名 `agentic-query`）和可嵌入 Rust 库（`agentic_query`）。接入更多数据源（S3 Parquet、CSV）、SQLite 元数据目录与标准 MCP Server 托管属于下一阶段演进目标，详见下方 [演进方向](#演进方向面向-agent-的多数据源-mcp-查询引擎)。

## 当前特性

- **免同步、实时直查**：不把源数据复制到本地索引，源表插入的新数据下一次查询立即可见。
- **DuckDB 统一查询内核**：进程内 DuckDB `bundled` 编译，通过官方 `mysql` 扩展以 `ATTACH ... (TYPE mysql, READ_ONLY)` 只读挂载 MySQL，不依赖独立 MySQL 客户端 crate。
- **自研 Agent 友好 JSON DSL**：单次调用表达表名、关键词匹配、嵌套布尔过滤（`and`/`or`）、显式排序与分页；未知字段、拼错字段、非法操作符一律拒绝并给出精确字段路径，绝不静默丢掉过滤条件。
- **参数化 SQL 编译**：所有过滤值与关键词均绑定为 `?` 参数，不拼接明文值进 SQL。
- **Schema 自描述**：`agentic-query dsl-schema` 无需连接 MySQL 即可输出完整 JSON Schema（Draft 2020-12），供 Agent 先读 Schema 再构造参数。
- **密码零泄露**：密码仅从环境变量读取，经 `CREATE TEMPORARY SECRET` 传递；错误消息与 Debug 输出自动脱敏；`executed_sql` 只回显参数化 SQL。
- **库与服务解耦**：核心逻辑位于 `src/lib.rs`，接口不依赖 `clap` 类型、不主动调用 `exit`，便于后续封装为管理 API 或 MCP 服务。

## 环境要求

- **Rust 最新稳定版**（`rust-toolchain.toml` 配置 `channel = "stable"`，含 `rustfmt`、`clippy`）。本机开发验证版本为 `1.101.0`（edition 2024）。
- **C++ 编译工具**：`cc`/`clang`、`make`（`bundled` 模式在首次构建时会用 `cc` 编译 DuckDB 源码，通常耗时 1～5 分钟，属一次性成本；`target` 缓存后增量构建为秒级）。内存或 CPU 紧张时可用 `CARGO_BUILD_JOBS=2 cargo build` 控制并行编译任务数。
- **`mysql` 扩展运行时加载**：程序运行时会按顺序尝试加载 DuckDB 的 `mysql` 扩展：
  1. 若传入 `--mysql-extension-path`，优先 `LOAD '<该路径>'`（适合离线环境预置扩展文件）；
  2. 尝试本地已有/自动加载 `LOAD mysql`；
  3. 尝试 `INSTALL mysql; LOAD mysql;`（从 DuckDB 官方扩展仓库下载与当前引擎版本匹配的扩展二进制）。

## 构建与质量检查

```bash
cargo build --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo doc --no-deps
```

运行离线可执行示例（无需 MySQL、无需网络，使用真实内存 DuckDB 演示 DSL→SQL 编译→执行）：

```bash
cargo run --example basic_search
```

## 快速开始

构建出的二进制文件名为 `agentic-query`（也可直接用下面的 `cargo run` 方式运行）：

```bash
cargo build --release
./target/release/agentic-query --help
```

### 1. 查看 DSL JSON Schema（供 Agent 自校验）

```bash
cargo run --quiet -- dsl-schema > query-dsl.schema.json
```

### 2. 配置 MySQL 连接

推荐用环境变量传密码（默认变量名为 `AI_SEARCH_MYSQL_PASSWORD`，也可通过 `--password-env` 指定其他变量名；若指定变量未设置，回退读取 `MYSQL_PWD`）。强烈建议使用 **只读 MySQL 账号**。

```bash
export AI_SEARCH_MYSQL_PASSWORD='<你的密码>'
```

### 3. 执行 DSL 查询

```bash
cargo run --quiet -- search \
  --host 127.0.0.1 --port 3306 \
  --user <MYSQL_USER> --database <MYSQL_DB> \
  --query '{
    "from": "articles",
    "match": { "fields": ["title", "body"], "query": "DuckDB" },
    "filter": { "and": [ { "field": "status", "op": "in", "value": ["published", "draft"] } ] },
    "sort": [ { "field": "id", "order": "desc" } ],
    "limit": 10
  }'
```

也可以把 DSL 写入文件（如 `query.json`）用 `--query-file query.json` 传入，或用 `--query-file -` 从标准输入读入。

成功时 stdout 仅输出一个 JSON 对象：

```json
{
  "schema_version": "1.0",
  "query_id": "q_...",
  "source_table": "articles",
  "row_count": 1,
  "rows": [ { "id": 2, "title": "DuckDB 搜索实践", "...": "..." } ],
  "executed_sql": "SELECT * FROM \"ai_search_db\".\"articles\" WHERE ... LIMIT 10 OFFSET 0"
}
```

## 查询 DSL 与错误处理概览

`QueryDsl` 是面向 Agent 的声明式 JSON 查询格式，顶层包含 6 个字段：`from`（目标表名，必填）、`match`（多列关键词匹配）、`filter`（`and`/`or` 嵌套过滤树）、`sort`（排序）、`limit`（默认 10，最大 100）、`offset`（分页偏移）。所有过滤值均以参数化方式绑定。

- **严格校验**：任何未知字段或拼错字段（如把 `filter` 写成 `filters`）都会被拒绝，错误消息给出精确字段路径，绝不静默丢掉过滤条件。
- **机器自校验**：可通过 `agentic-query dsl-schema` 获取 JSON Schema（Draft 2020-12）先校验再执行。
- **结构化错误**：失败时 stdout 依然返回合法 JSON（含 `query_id` 和 `error.code` / `message` / `retryable`），不会把密码或人类提示混入标准输出。退出码 `0` 表示成功，`2` 表示 DSL 或调用参数错误（应修改请求而非重试），`1` 表示扩展、连接或执行错误（是否可重试看 `retryable`）。

完整的字段约束、`filter` 表达式节点、NULL 语义与错误码表见参考文档：[**QueryDsl 语法规范与错误码参考**](docs/query-dsl-reference.md)。

## 作为库使用

核心同步入口在 `agentic_query` crate 中：

```rust
use agentic_query::{MySqlConnectionConfig, execute_query, parse_query_dsl};

fn query_example() -> Result<(), Box<dyn std::error::Error>> {
    let dsl = parse_query_dsl(r#"{"from":"articles","match":{"fields":["title"],"query":"rust"},"limit":5}"#)?;
    let cfg = MySqlConnectionConfig::new(
        "127.0.0.1", 3306, "readonly_user", "blog",
        std::env::var("AI_SEARCH_MYSQL_PASSWORD")?,
    );
    let result = execute_query(&dsl, &cfg, Some("req_001"))?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
```

`execute_query` 为同步阻塞调用且不依赖全局可变连接单例；后续封装 HTTP 或 MCP handler 时可在阻塞任务池（如 `tokio::task::spawn_blocking`）中复用核心查询逻辑。

## 演进方向：面向 Agent 的多数据源 MCP 查询引擎

以下为项目的规划架构方向（**尚未在当前代码中实现**）：

- **注册即定义 MCP + 绑定数据源**：管理员通过管理 API 注册一个查询型 MCP Server，同时声明它的名称、底层数据源连接（MySQL、对象存储 Parquet、本地白名单目录 CSV）以及允许开放的数据集与列白名单。
- **查询必经 DuckDB**：Agent 调 MCP 工具传入 `QueryDsl`，平台严格校验数据集归属、列白名单与查询上限后编译为参数化 SQL，在 DuckDB 中直查已挂载/预建 VIEW 的数据源。规划增强 `fields` 列裁剪、查询超时中断与返回字节截断。
- **标准 MCP 发现与使用**：
  - 平台提供兼容官方规范的 **MCP Registry v0.1 目录接口**（`GET /v0.1/servers`），返回已启用 MCP Server 的集合及各端点地址；
  - 标准 MCP Client 将端点地址写入自身客户端配置完成注册，再连接独立的 **`/mcp/{slug}`** Streamable HTTP 端点，走标准 `initialize` → `tools/list` → `tools/call` 流程。
- **SQLite 只存元数据**：使用 SQLite（WAL）存 `mcp_servers`、`data_sources`、`datasets`、`query_audit_logs` 四张管理表，不存业务数据；进程重启后可从元数据自动恢复 DuckDB 挂载。
- **许可证与安全**：项目采用 `Apache-2.0` 许可证；密码与密钥只通过环境变量引用，错误输出与审计日志自动脱敏。
- **后续迭代**：多租户隔离、通用行级安全策略（RLS）及受控聚合分析能力在核心链路稳定后逐步引入。

## 测试说明

- `cargo test` 默认运行全部单元测试、CLI 二进制契约测试、DSL/响应 JSON Schema 交叉测试以及**真实进程内 DuckDB** 集成测试（含引擎版本 >= 2.0 断言），不使用 mock。
- `tests/mysql_e2e.rs` 在缺少以下环境变量时会打印 `SKIP` 并正常跳过；设置齐全后会真实连接 MySQL 验证扩展查询与结果一致性：

```bash
export AI_SEARCH_MYSQL_TEST_HOST=127.0.0.1
export AI_SEARCH_MYSQL_TEST_PORT=3306
export AI_SEARCH_MYSQL_TEST_USER=<USER>
export AI_SEARCH_MYSQL_TEST_PASSWORD=<PASSWORD>
export AI_SEARCH_MYSQL_TEST_DB=<DB>   # 该库内需有 articles 测试表（见规格 quickstart.md）
cargo test --test mysql_e2e -- --nocapture
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
