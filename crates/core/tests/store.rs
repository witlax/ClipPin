//! 存储层集成测试：拼音检索、老库迁移、置顶/删除。

use myco_core::db::Store;
use myco_core::model::ItemKind;
use rusqlite::Connection;

fn tmp_db(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("myco-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("myco.db");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    path
}

#[test]
fn pinyin_and_cjk_search() {
    let path = tmp_db("pinyin");
    let store = Store::open(&path).unwrap();
    store
        .insert_text(ItemKind::Text, "背景噪声成像方法", None)
        .unwrap();
    store.insert_text(ItemKind::Text, "hello world", None).unwrap();

    let by_initials = store.search("bj", 10).unwrap();
    assert_eq!(by_initials.len(), 1, "bj 应该命中「背景噪声」");
    assert!(by_initials[0].text.as_deref().unwrap().contains("背景噪声"));

    let by_cjk = store.search("噪声", 10).unwrap();
    assert_eq!(by_cjk.len(), 1);

    let by_ascii = store.search("hello", 10).unwrap();
    assert_eq!(by_ascii.len(), 1, "纯字母查询要同时保留字面命中");

    assert!(store.search("zzzz", 10).unwrap().is_empty());
}

#[test]
fn dedupe_keeps_single_row() {
    let path = tmp_db("dedupe");
    let store = Store::open(&path).unwrap();
    for _ in 0..5 {
        store.insert_text(ItemKind::Text, "重复内容", None).unwrap();
    }
    assert_eq!(store.count().unwrap(), 1);
}

#[test]
fn pin_survives_prune_and_delete_works() {
    let path = tmp_db("pin");
    let store = Store::open(&path).unwrap();
    store.insert_text(ItemKind::Text, "置顶项", None).unwrap();
    store.insert_text(ItemKind::Text, "普通项", None).unwrap();

    let items = store.recent(10).unwrap();
    let pinned = items
        .iter()
        .find(|i| i.text.as_deref() == Some("置顶项"))
        .unwrap();
    store.toggle_pin(pinned.id).unwrap();

    // 条数上限 1，只该淘汰非置顶项。
    store.prune(1, 0).unwrap();
    let left = store.recent(10).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].text.as_deref(), Some("置顶项"));
    assert!(left[0].pinned);

    store.delete(left[0].id).unwrap();
    assert_eq!(store.count().unwrap(), 0);
}

#[test]
fn migrates_v1_database() {
    let path = tmp_db("migrate");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE items (
                id INTEGER PRIMARY KEY, hash TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
                text TEXT, preview TEXT NOT NULL, source_app TEXT,
                size INTEGER NOT NULL DEFAULT 0, blob_path TEXT,
                pinned INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL
            );
            CREATE VIRTUAL TABLE items_fts USING fts5(
                text, content='items', content_rowid='id', tokenize='trigram'
            );
            CREATE TRIGGER items_ai AFTER INSERT ON items BEGIN
                INSERT INTO items_fts(rowid, text) VALUES (new.id, coalesce(new.text, ''));
            END;
            PRAGMA user_version = 1;
            INSERT INTO items(hash, kind, text, preview, created_at)
                VALUES ('old1', 'text', '剪贴板老数据', '剪贴板老数据', 1700000000);
            "#,
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    // 迁移后老数据应该补上拼音索引。
    let hits = store.search("jtb", 10).unwrap();
    assert_eq!(hits.len(), 1, "迁移后 jtb 应该命中「剪贴板老数据」");
    let version: i64 = {
        let conn = Connection::open(&path).unwrap();
        conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    };
    assert_eq!(version, 2);
}

#[test]
fn blob_paths_rejects_missing_items_table() {
    let path = tmp_db("blob-paths-missing-table");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (id INTEGER);")
            .unwrap();
    }
    let store = Store::open_readonly(&path).unwrap();
    assert!(store.blob_paths().is_err());
}

#[test]
fn blob_paths_rejects_bad_row_instead_of_returning_partial_results() {
    let path = tmp_db("blob-paths-bad-row");
    let store = Store::open(&path).unwrap();
    assert!(store.blob_paths().unwrap().is_empty());
    let conn = Connection::open(&path).unwrap();
    store.insert_text(ItemKind::Text, "ordinary", None).unwrap();
    assert_eq!(
        conn.execute("UPDATE items SET blob_path = '0123456789abcdef.png'", [])
            .unwrap(),
        1
    );
    assert_eq!(store.blob_paths().unwrap(), vec!["0123456789abcdef.png"]);
    store
        .insert_text(ItemKind::Text, "malformed", None)
        .unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE items SET blob_path = X'FF' WHERE blob_path IS NULL",
            [],
        )
        .unwrap(),
        1
    );
    assert!(store.blob_paths().is_err());
}
