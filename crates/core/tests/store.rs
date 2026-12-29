//! 存储层集成测试：拼音检索、老库迁移、置顶/删除。

use clippin_core::db::Store;
use clippin_core::model::ItemKind;
use rusqlite::Connection;

fn tmp_db(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("clippin-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clippin.db");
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
    store
        .insert_text(ItemKind::Text, "hello world", None)
        .unwrap();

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
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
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

#[test]
fn search_page_filters_kind_before_limit_and_paginates() {
    use clippin_core::model::ItemKind as K;

    let path = tmp_db("search-page");
    let store = Store::open(&path).unwrap();
    // 旧图片先插入（id 最小、时间最早），随后灌入 301 条新文本。
    store
        .insert_image(
            b"fake-image-bytes-for-hash",
            "C:/blobs/irrelevant.png",
            800,
            600,
        )
        .unwrap();
    for i in 0..301 {
        store
            .insert_text(K::Text, &format!("newer text item {i}"), None)
            .unwrap();
    }
    assert_eq!(store.count().unwrap(), 302);

    // 按类型过滤必须在 LIMIT 之前生效：否则旧图片会被最新 300 条文本挤掉。
    let images = store
        .search_page("", Some(&[K::Image]), false, 10, 0)
        .unwrap();
    assert_eq!(images.len(), 1, "旧图片必须仍能被按图检索到");
    assert!(matches!(images[0].kind, K::Image));
    // 图片与文件是独立类型
    let files = store
        .search_page("", Some(&[K::Files]), false, 10, 0)
        .unwrap();
    assert!(files.is_empty());
    let texts = store
        .search_page("", Some(&[K::Text]), false, 5, 0)
        .unwrap();
    assert_eq!(texts.len(), 5);
    assert!(texts.iter().all(|i| matches!(i.kind, K::Text)));

    // 分页覆盖全部条目且不重不漏。
    let mut ids = Vec::new();
    for offset in [0usize, 100, 200, 300] {
        let page = store.search_page("", None, false, 100, offset).unwrap();
        ids.extend(page.into_iter().map(|i| i.id));
    }
    assert_eq!(ids.len(), 302);
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), 302);

    // 同秒写入用 id 降序稳定排序。
    let first_page = store.search_page("", None, false, 5, 0).unwrap();
    let first_ids: Vec<i64> = first_page.iter().map(|i| i.id).collect();
    assert!(
        first_ids.windows(2).all(|w| w[0] > w[1]),
        "created_at 相同必须按 id 稳定排序: {first_ids:?}"
    );

    // limit=0 不返回任何行；prune 上限 0 表示不限条数。
    assert!(store.search_page("", None, false, 0, 0).unwrap().is_empty());
    store.prune(0, 0).unwrap();
    assert_eq!(store.count().unwrap(), 302);
}

#[test]
fn pinned_items_stay_at_top_across_pages() {
    use clippin_core::model::ItemKind as K;

    let path = tmp_db("pinned-pages");
    let store = Store::open(&path).unwrap();
    for i in 0..5 {
        store
            .insert_text(K::Text, &format!("row {i}"), None)
            .unwrap();
    }
    let items = store.recent(10).unwrap();
    let oldest = items.iter().map(|i| i.id).min().unwrap();
    store.toggle_pin(oldest).unwrap();

    let page1 = store.search_page("", None, false, 2, 0).unwrap();
    assert_eq!(page1[0].id, oldest, "置顶项永远在第一页最前");
    assert!(page1[0].pinned);
    let page2 = store.search_page("", None, false, 2, 2).unwrap();
    assert!(
        page2.iter().all(|i| i.id != oldest),
        "置顶项不能在后一页重复出现"
    );
    let only_pinned = store.search_page("", None, true, 10, 0).unwrap();
    assert_eq!(only_pinned.len(), 1);
    assert_eq!(only_pinned[0].id, oldest);
}
