use std::collections::BTreeSet;

use agentic_query::{compile_dsl_sql, parse_query_dsl};
use duckdb::{Connection, params_from_iter};

fn setup_table(conn: &Connection) {
    conn.execute_batch(
        r#"
        CREATE TABLE articles (
            id BIGINT PRIMARY KEY,
            title VARCHAR,
            body VARCHAR,
            category VARCHAR,
            status VARCHAR,
            price DOUBLE
        );
        INSERT INTO articles VALUES
            (1, 'Rust 入门指南', '介绍所有权与生命周期', 'tech', 'published', 10.5),
            (2, 'DuckDB 搜索实践', '使用 mysql 扩展直连查询', 'tech', 'published', 20.0),
            (3, '100% 字面匹配测试', '包含 50%_ 与反斜杠 \ 符号', 'misc', 'draft', 15.0),
            (4, 'Cooking Recipes', 'Tomato soup recipe', 'food', 'published', 30.0),
            (5, NULL, '空标题记录测试', 'misc', 'archived', NULL),
            (6, 'OR 1=1 注入字面测试', '含单引号 '' 的文本', 'misc', 'draft', 5.5),
            (7, 'Rust 进阶', 'unsafe 与宏', 'tech', 'draft', 40.0),
            (8, 'a_b 下划线测试', '下划线 _ 字面', 'misc', 'published', 12.0);
        "#,
    )
    .unwrap();
}

fn run_ids(conn: &Connection, dsl_json: &str) -> Vec<i64> {
    let dsl = parse_query_dsl(dsl_json).unwrap();
    let compiled = compile_dsl_sql(&dsl, &["articles"]).unwrap();
    let mut stmt = conn.prepare(&compiled.sql).unwrap();
    let mut rows = stmt
        .query(params_from_iter(compiled.params.iter()))
        .unwrap();
    let mut ids = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        ids.push(row.get::<_, i64>(0).unwrap());
    }
    ids
}

fn as_set(ids: &[i64]) -> BTreeSet<i64> {
    ids.iter().copied().collect()
}

#[test]
fn duckdb_engine_version_is_2_or_above() {
    let conn = Connection::open_in_memory().unwrap();
    let version: String = conn
        .query_row("SELECT version()", [], |r| r.get(0))
        .unwrap();
    assert!(
        version.starts_with("v2.") || version.starts_with("2."),
        "expected DuckDB >= 2.0, got {version}"
    );
}

#[test]
fn keyword_and_filter_dsl_matches_expected_sets() {
    let conn = Connection::open_in_memory().unwrap();
    setup_table(&conn);

    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","match":{"fields":["title","body"],"query":"DuckDB"}}"#
        )),
        BTreeSet::from([2])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","match":{"fields":["title","body"],"query":"Rust"},"filter":{"field":"status","op":"eq","value":"published"}}"#
        )),
        BTreeSet::from([1])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","match":{"fields":["title"],"query":"%"}}"#
        )),
        BTreeSet::from([3])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","match":{"fields":["title"],"query":"a_b"}}"#
        )),
        BTreeSet::from([8])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","match":{"fields":["title","body"],"query":"' OR 1=1 --"}}"#
        )),
        BTreeSet::new()
    );
}

#[test]
fn filter_tree_null_semantics_sort_and_pagination() {
    let conn = Connection::open_in_memory().unwrap();
    setup_table(&conn);

    assert_eq!(
        run_ids(
            &conn,
            r#"{"from":"articles","filter":{"field":"status","op":"in","value":["draft","archived"]},"sort":[{"field":"id","order":"desc"}]}"#
        ),
        vec![7, 6, 5, 3]
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","filter":{"and":[{"field":"price","op":"gte","value":15.0},{"or":[{"field":"category","op":"eq","value":"tech"},{"field":"category","op":"eq","value":"misc"}]}]}}"#
        )),
        BTreeSet::from([2, 3, 7])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","filter":{"field":"title","op":"is_null"}}"#
        )),
        BTreeSet::from([5])
    );
    assert_eq!(
        as_set(&run_ids(
            &conn,
            r#"{"from":"articles","filter":{"field":"title","op":"ne","value":"Rust 进阶"}}"#
        )),
        BTreeSet::from([1, 2, 3, 4, 6, 8])
    );
    let paginated = run_ids(
        &conn,
        r#"{"from":"articles","sort":[{"field":"id","order":"asc"}],"limit":2,"offset":3}"#,
    );
    assert_eq!(paginated, vec![4, 5]);
}
