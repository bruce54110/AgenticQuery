# QueryDsl 语法规范与错误码参考

本文档为 `agentic-query`（AgenticQuery）当前 v0.1.0 的完整参数格式与错误契约参考。README 仅保留概览。

机器可读 Schema（Draft 2020-12）：

- 通过命令生成：`agentic-query dsl-schema`
- 仓库内文件：[`schemas/query-dsl.schema.json`](../schemas/query-dsl.schema.json)、[`schemas/query-result.schema.json`](../schemas/query-result.schema.json)、[`schemas/query-error.schema.json`](../schemas/query-error.schema.json)

## 1. 顶层字段

顶层只接受以下 6 个字段（其余任何字段——例如把 `filter` 拼错成 `filters`——都会被拒绝并报 `INVALID_DSL`）：

| 字段 | 类型 | 必填 / 默认 | 说明 |
|------|------|-------------|------|
| `from` | string | **必填** | 目标表名（1～128 字符，不含 NUL）。SQL 中以双引号安全转义 |
| `match` | object | 可选 | 关键词子串匹配：`fields`（1～20 个列名数组）、`query`（0～4096 字符字符串）、`op`（可省略，默认且仅支持 `"contains"`）。多列之间 `OR`；`%`、`_`、`\` 按字面量匹配。`query` 为空串时不加关键词条件 |
| `filter` | object | 可选 | 过滤表达式树（见下节）。与 `match` 之间为 `AND` |
| `sort` | array | 可选，默认 `[]` | 最多 5 个排序项 `{ "field": "<列>", "order": "asc"\|"desc" }`（`order` 默认 `"asc"`）。未提供 `sort` 时不承诺源默认返回顺序 |
| `limit` | integer | 可选，默认 `10` | 返回行数上限，范围 `1..=100` |
| `offset` | integer | 可选，默认 `0` | 偏移行数，范围 `0..=100000` |

## 2. `filter` 表达式节点

`filter` 支持 5 种互斥节点形式（不允许混合多余键）：

| 形式 | 示例 | 编译为 SQL |
|------|------|------------|
| `and` 组合 | `{ "and": [ <节点1>, <节点2>, ... ] }` | 各子节点用 `AND` 连接并加外层括号（子项 1～64） |
| `or` 组合 | `{ "or": [ <节点1>, <节点2>, ... ] }` | 各子节点用 `OR` 连接并加外层括号（子项 1～64） |
| 比较叶子 | `{ "field": "age", "op": "gte", "value": 18 }` | `op` 支持 `eq`/`ne`/`gt`/`gte`/`lt`/`lte`；`value` 为 JSON 字符串或数字（分别绑定为字符串或数值参数）。`ne` 编译为 `<>` |
| `in` 叶子 | `{ "field": "status", "op": "in", "value": ["a", "b"] }` | `"col" IN (?, ?)`；数组长度 1～500，元素须全为字符串或全为数字 |
| `is_null` 叶子 | `{ "field": "deleted_at", "op": "is_null" }` | `"col" IS NULL`（`value` 可省略或为 `null`，不可为非空值） |

**规模上限**：过滤树最大嵌套深度 `8`（根节点为第 1 层）、节点总数上限 `64`（含逻辑与叶子节点）。

**SQL NULL 三值逻辑**：比较操作（`=`、`<>`、`>` 等）遵循标准 SQL NULL 语义——当列值为 `NULL` 时比较结果不为 `TRUE`，不会命中该行；显式匹配 `NULL` 请使用 `is_null`。`rows` 返回 `SELECT *` 的全列对象（BLOB/二进制值编码为 `0x` 前缀 hex 字符串；Date/Timestamp/Decimal 以字符串返回，整数/浮点/布尔/null 保持 JSON 原生类型）。字段裁剪投影（`fields` 参数）与批量多查询尚未在当前 v0.1.0 中实现（列裁剪已列入下一阶段演进规划）。

## 3. 错误码与退出码

失败时 stdout 仍为合法 JSON（含 `schema_version`、合法 `query_id` 和 `error`），退出码如下：

| 退出码 | `error.code` | 说明 / `retryable` |
|--------|--------------|--------------------|
| `0` | 无 | 查询成功（含 0 行）或 `dsl-schema` 成功 |
| `2` | `INVALID_DSL` | JSON 语法错误、未知字段、`op`/`order` 非法、类型不符、`in` 空/混合数组、超深度或超节点数、数值越界（`retryable=false`）。在进入任何 MySQL 连接之前拒绝 |
| `2` | `INVALID_ARGUMENT` | CLI 参数缺失/冲突/clap 语法错误、`--query-file` 读取失败、连接参数（host/port/user/database/memory_limit/threads/query_id）非法（`retryable=false`） |
| `1` | `MYSQL_EXTENSION_UNAVAILABLE` | `mysql` 扩展加载与安装均失败（网络/下载超时时 `retryable=true`，否则 `false`） |
| `1` | `MYSQL_CONNECTION_FAILED` | MySQL 连接拒绝、网络超时、连接丢失（`retryable=true`） |
| `1` | `MYSQL_AUTH_FAILED` | MySQL 认证失败（如 1045 Access denied，`retryable=false`） |
| `1` | `MYSQL_PERMISSION_DENIED` | 权限不足（如 1142 command denied，`retryable=false`） |
| `1` | `TABLE_NOT_FOUND` | 保留错误码（Schema 兼容保留；查询执行路径不单独返回，统一归 `QUERY_EXECUTION_FAILED`） |
| `1` | `QUERY_EXECUTION_FAILED` | DuckDB 连接执行查询/SQL 报错（含表或列不存在、语法/类型错误及结果读取失败等，`retryable=false`，`message` 为引擎原始错误文本并经密码脱敏） |

CLI 参数语法错误同样返回退出码 `2` 与 `INVALID_ARGUMENT` JSON（人类提示不混入 stdout JSON）。
