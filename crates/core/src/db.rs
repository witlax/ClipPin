use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OpenFlags, Row};

use crate::hash::content_hash;
use crate::model::{ClipItem, ItemKind};
use crate::pinyin;

/// 库结构版本，写进 `PRAGMA user_version`。
/// 1：M0 初始结构（items + FTS5 trigram + 三个同步触发器）
/// 2：加 `py` 列（拼音首字母索引）
const SCHEMA_VERSION: i64 = 2;

pub struct Store {
    conn: Connection,
}

pub fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let conn = Connection::open(path).context("打开数据库失败")?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;",
        )?;
        conn.busy_timeout(std::time::Duration::from_millis(1500))?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_readonly(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .context("只读打开数据库失败")?;
        conn.busy_timeout(std::time::Duration::from_millis(800))?;
        Ok(Self { conn })
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);

        if version < 1 {
            self.conn
                .execute_batch(
                    r#"
            CREATE TABLE IF NOT EXISTS items (
                id          INTEGER PRIMARY KEY,
                hash        TEXT NOT NULL UNIQUE,
                kind        TEXT NOT NULL,
                text        TEXT,
                preview     TEXT NOT NULL,
                source_app  TEXT,
                size        INTEGER NOT NULL DEFAULT 0,
                blob_path   TEXT,
                pinned      INTEGER NOT NULL DEFAULT 0,
                created_at  INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC);

            CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
                text,
                content='items',
                content_rowid='id',
                tokenize='trigram'
            );

            CREATE TRIGGER IF NOT EXISTS items_ai AFTER INSERT ON items BEGIN
                INSERT INTO items_fts(rowid, text) VALUES (new.id, coalesce(new.text, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS items_ad AFTER DELETE ON items BEGIN
                INSERT INTO items_fts(items_fts, rowid, text)
                VALUES ('delete', old.id, coalesce(old.text, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS items_au AFTER UPDATE ON items BEGIN
                INSERT INTO items_fts(items_fts, rowid, text)
                VALUES ('delete', old.id, coalesce(old.text, ''));
                INSERT INTO items_fts(rowid, text) VALUES (new.id, coalesce(new.text, ''));
            END;
            "#,
                )
                .context("建表失败")?;
        }

        if version < 2 {
            let has_py: bool = self
                .conn
                .prepare("SELECT 1 FROM pragma_table_info('items') WHERE name = 'py'")?
                .exists([])?;
            if !has_py {
                self.conn
                    .execute("ALTER TABLE items ADD COLUMN py TEXT NOT NULL DEFAULT ''", [])
                    .context("加 py 列失败")?;
            }
            self.backfill_py()?;
        }

        if version < SCHEMA_VERSION {
            self.conn
                .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        }
        Ok(())
    }

    /// 老库升级后补齐拼音首字母；一次性，最多几千行。
    fn backfill_py(&self) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, coalesce(text, preview) FROM items WHERE py = ''")?;
        let rows: Vec<(i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        let mut update = self.conn.prepare("UPDATE items SET py = ?1 WHERE id = ?2")?;
        self.conn.execute_batch("BEGIN")?;
        for (id, text) in rows {
            update.execute(params![pinyin::initials(&text), id])?;
        }
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }

    /// 插入一条文本类记录；同 hash 只更新时间为最新（不新增行）。
    pub fn insert_text(
        &self,
        kind: ItemKind,
        text: &str,
        source_app: Option<&str>,
    ) -> Result<()> {
        let hash = content_hash(kind.as_str(), text.as_bytes());
        let preview = make_preview(text);
        let py = pinyin::initials(text);
        self.conn.execute(
            "INSERT INTO items(hash, kind, text, preview, py, source_app, size, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(hash) DO UPDATE SET
                created_at = excluded.created_at,
                py = excluded.py,
                source_app = coalesce(excluded.source_app, items.source_app)",
            params![
                hash,
                kind.as_str(),
                text,
                preview,
                py,
                source_app,
                text.len() as i64,
                now_ts()
            ],
        )?;
        Ok(())
    }

    /// 插入一条文件列表记录。
    pub fn insert_files(&self, files: &[String], source_app: Option<&str>) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let joined = files.join("\n");
        let hash = content_hash("files", joined.as_bytes());
        let preview = if files.len() == 1 {
            files[0].clone()
        } else {
            format!("{} 个文件：{}", files.len(), files[0])
        };
        self.conn.execute(
            "INSERT INTO items(hash, kind, text, preview, py, source_app, size, created_at)
             VALUES (?1, 'files', ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(hash) DO UPDATE SET created_at = excluded.created_at",
            params![
                hash,
                joined,
                preview.chars().take(160).collect::<String>(),
                pinyin::initials(&joined),
                source_app,
                joined.len() as i64,
                now_ts()
            ],
        )?;
        Ok(())
    }

    /// 插入一张图片历史；png 只用来算指纹和大小。
    pub fn insert_image(&self, png: &[u8], blob_path: &str, width: u32, height: u32) -> Result<()> {
        let hash = crate::image_util::png_fingerprint(png)
            .unwrap_or_else(|| content_hash("image", png));
        let preview = format!("图片 {width}×{height}");
        self.conn.execute(
            "INSERT INTO items(hash, kind, text, preview, py, size, blob_path, created_at)
             VALUES (?1, 'image', NULL, ?2, '', ?3, ?4, ?5)
             ON CONFLICT(hash) DO UPDATE SET created_at = excluded.created_at",
            params![hash, preview, png.len() as i64, blob_path, now_ts()],
        )?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<ClipItem>> {        let mut stmt = self.conn.prepare(
            "SELECT id, kind, preview, text, source_app, size, pinned, created_at, blob_path
             FROM items ORDER BY pinned DESC, created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], map_item)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<ClipItem>> {
        let q = query.trim();
        if q.is_empty() {
            return self.recent(limit);
        }
        let lower = q.to_lowercase();

        // 纯字母查询：走拼音首字母列（bj → 背景噪声），同时保留字面命中。
        if pinyin::is_letter_query(&lower) {
            let like = format!("%{}%", escape_like(&lower));
            let mut stmt = self.conn.prepare(
                "SELECT id, kind, preview, text, source_app, size, pinned, created_at, blob_path
                 FROM items
                 WHERE py LIKE ?1 ESCAPE '\\'
                    OR text LIKE ?1 ESCAPE '\\'
                    OR preview LIKE ?1 ESCAPE '\\'
                 ORDER BY pinned DESC, created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![like, limit as i64], map_item)?;
            return Ok(rows.filter_map(|r| r.ok()).collect());
        }

        // trigram 分词对 1-2 个字符无法建索引，退回 LIKE。
        if q.chars().count() < 3 {
            let like = format!("%{}%", escape_like(q));
            let mut stmt = self.conn.prepare(
                "SELECT id, kind, preview, text, source_app, size, pinned, created_at, blob_path
                 FROM items
                 WHERE text LIKE ?1 ESCAPE '\\' OR preview LIKE ?1 ESCAPE '\\'
                 ORDER BY pinned DESC, created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![like, limit as i64], map_item)?;
            return Ok(rows.filter_map(|r| r.ok()).collect());
        }

        let fts_query = format!("\"{}\"", q.replace('"', "\"\""));
        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.kind, i.preview, i.text, i.source_app, i.size, i.pinned, i.created_at, i.blob_path
             FROM items i JOIN items_fts f ON f.rowid = i.id
             WHERE items_fts MATCH ?1
             ORDER BY i.pinned DESC, i.created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_query, limit as i64], map_item)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn toggle_pin(&self, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE items SET pinned = 1 - pinned WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM items WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn clear_unpinned(&self) -> Result<usize> {
        let n = self
            .conn
            .execute("DELETE FROM items WHERE pinned = 0", [])?;
        Ok(n)
    }

    /// 条数 + 天数双限，保留置顶项。
    pub fn prune(&self, max_items: usize, max_days: i64) -> Result<()> {
        if max_days > 0 {
            let cutoff = now_ts() - max_days * 86_400;
            self.conn.execute(
                "DELETE FROM items WHERE pinned = 0 AND created_at < ?1",
                params![cutoff],
            )?;
        }
        if max_items > 0 {
            self.conn.execute(
                "DELETE FROM items WHERE pinned = 0 AND id NOT IN (
                    SELECT id FROM items ORDER BY pinned DESC, created_at DESC LIMIT ?1
                 )",
                params![max_items as i64],
            )?;
        }
        Ok(())
    }

    pub fn count(&self) -> Result<i64> {
        let n: i64 = self
            .conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))?;
        Ok(n)
    }

    /// 多选删除：一条 SQL 干完，避免 N 次往返。
    pub fn delete_many(&self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let list = ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let n = self
            .conn
            .execute(&format!("DELETE FROM items WHERE id IN ({list})"), [])?;
        Ok(n)
    }

    /// 清除 `ts` 之前的记录（不含置顶）。0 = 清空除置顶外的全部。
    /// 删除「最近 ts 到 now」这段区间内的条目（与 Edge 清除浏览记录一致：选最近 1 小时就删最近 1 小时内的）。
    pub fn clear_before(&self, ts: i64) -> Result<usize> {
        let n = if ts <= 0 {
            self.conn
                .execute("DELETE FROM items WHERE pinned = 0", [])?
        } else {
            self.conn.execute(
                "DELETE FROM items WHERE pinned = 0 AND created_at >= ?1",
                params![ts],
            )?
        };
        Ok(n)
    }

    /// 库里所有条目的文件引用（blobs 的绝对路径），给孤儿回收用。
    pub fn blob_paths(&self) -> Vec<String> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT blob_path FROM items WHERE blob_path IS NOT NULL")
        else {
            return Vec::new();
        };
        let rows = stmt.query_map([], |r| r.get::<_, String>(0));
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 连置顶一起清（用户在清除对话框里明确取消了「保留置顶」）。
    pub fn clear_before_all(&self, ts: i64) -> Result<usize> {
        let n = if ts <= 0 {
            self.conn.execute("DELETE FROM items", [])?
        } else {
            self.conn
                .execute("DELETE FROM items WHERE created_at >= ?1", params![ts])?
        };
        Ok(n)
    }

    /// 按时间段统计条数（清除对话框里先告诉用户会删多少）。
    pub fn count_before(&self, ts: i64, include_pinned: bool) -> i64 {
        let sql = if ts <= 0 {
            if include_pinned {
                "SELECT count(*) FROM items"
            } else {
                "SELECT count(*) FROM items WHERE pinned = 0"
            }
        } else if include_pinned {
            "SELECT count(*) FROM items WHERE created_at >= ?1"
        } else {
            "SELECT count(*) FROM items WHERE pinned = 0 AND created_at >= ?1"
        };
        if ts <= 0 {
            self.conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
        } else {
            self.conn
                .query_row(sql, params![ts], |r| r.get(0))
                .unwrap_or(0)
        }
    }
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn map_item(row: &Row<'_>) -> rusqlite::Result<ClipItem> {
    let kind: String = row.get(1)?;
    Ok(ClipItem {
        id: row.get(0)?,
        kind: ItemKind::from_str(&kind),
        preview: row.get(2)?,
        text: row.get(3)?,
        source_app: row.get(4)?,
        size: row.get(5)?,
        pinned: row.get::<_, i64>(6)? != 0,
        created_at: row.get(7)?,
        blob_path: row.get(8)?,
    })
}

pub fn make_preview(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut s: String = line.trim().chars().take(160).collect();
    if s.is_empty() {
        s = text.chars().take(160).collect();
    }
    s
}

