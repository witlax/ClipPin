//! 历史记录唯一写入口。
//!
//! 剪贴板写入、截图交接、置顶、单删/多删、分时清空全部通过同一通道交给
//! 这个线程串行执行；IPC 线程通过带结果的回复通道等待真实写结果，失败不报成功。
//! prune / 孤儿清理也在同一线程里按写入触发，不会和写任务交错，也不会复用过期引用快照。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use clippin_core::db::Store;
use clippin_core::model::ItemKind;

pub enum HistoryCmd {
    Text {
        text: String,
        max_bytes: usize,
        source_app: Option<String>,
    },
    Files {
        files: Vec<String>,
        source_app: Option<String>,
    },
    Image {
        png: Vec<u8>,
        width: u32,
        height: u32,
        max_px: u32,
        /// 截图交接需要真实业务回执；剪贴板事件可传 None。
        reply: Option<Sender<Result<()>>>,
    },
    /// 005：图片 worker 已完成一次解码/降采样/编码，这里只按预计算存储指纹落盘并入库。
    ImageReady {
        png: Vec<u8>,
        width: u32,
        height: u32,
        fingerprint: String,
        source_app: Option<String>,
    },
    TogglePin {
        id: i64,
        reply: Sender<Result<()>>,
    },
    Delete {
        id: i64,
        reply: Sender<Result<()>>,
    },
    DeleteMany {
        ids: Vec<i64>,
        reply: Sender<Result<usize>>,
    },
    ClearBefore {
        ts: i64,
        include_pinned: bool,
        reply: Sender<Result<usize>>,
    },
    /// 等待前面所有命令执行完（测试与维护用）。
    #[allow(dead_code)]
    Sync {
        reply: Sender<()>,
    },
}

pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 落盘使用「同目录独占暂存 + 原子 rename 发布」；发布冲突时保留已有文件。
/// 指纹由调用方传入，避免在写库路径上重复解码计算。
fn save_blob_hashed(blobs_dir: &Path, fingerprint: &str, png: &[u8]) -> Option<String> {
    let hash = if fingerprint.trim().is_empty() {
        clippin_core::image_util::png_fingerprint(png)
            .unwrap_or_else(|| clippin_core::hash::content_hash("image", png))
    } else {
        fingerprint.trim().to_owned()
    };
    std::fs::create_dir_all(blobs_dir).ok()?;
    let path = blobs_dir.join(format!("{hash}.png"));
    if !path.exists() {
        let tmp = blobs_dir.join(format!(
            ".{hash}.{}.{}.tmp",
            std::process::id(),
            clippin_core::db::now_ts()
        ));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => file,
            Err(_) => return path.exists().then(|| path.to_string_lossy().into_owned()),
        };
        if file.write_all(png).and_then(|_| file.flush()).is_err() {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        drop(file);
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if !path.exists() {
                return None;
            }
        }
    }
    Some(path.to_string_lossy().into_owned())
}

/// 历史库图片入库：一次解码、可选降采样、至多一次编码；存盘/入库不再重复解码。
/// 只动历史库，不动用户保存的原图。无法解码的输入退回按字节指纹（兼容旧行为）。
pub fn store_image(
    blobs_dir: &Path,
    store: &Store,
    png: &[u8],
    width: u32,
    height: u32,
    max_px: u32,
) -> Result<()> {
    match clippin_core::image_util::prepare_history_image(png, max_px) {
        Ok(processed) => {
            let stored = save_blob_hashed(blobs_dir, &processed.stored_fingerprint, &processed.png)
                .ok_or_else(|| anyhow::anyhow!("存 blobs 失败"))?;
            store.insert_image_prehashed(
                &processed.stored_fingerprint,
                processed.png.len() as i64,
                &stored,
                processed.width,
                processed.height,
            )
        }
        Err(_) => {
            let fingerprint = clippin_core::hash::content_hash("image", png);
            let stored = save_blob_hashed(blobs_dir, &fingerprint, png)
                .ok_or_else(|| anyhow::anyhow!("存 blobs 失败"))?;
            store.insert_image_prehashed(&fingerprint, png.len() as i64, &stored, width, height)
        }
    }
}

fn apply(store: &Store, blobs_dir: &Path, cmd: HistoryCmd) {
    match cmd {
        HistoryCmd::Text {
            text,
            max_bytes,
            source_app,
        } => {
            let capped = truncate_utf8(&text, max_bytes);
            if !capped.is_empty() {
                let _ = store.insert_text(ItemKind::Text, capped, source_app.as_deref());
            }
        }
        HistoryCmd::Files { files, source_app } => {
            let _ = store.insert_files(&files, source_app.as_deref());
        }
        HistoryCmd::Image {
            png,
            width,
            height,
            max_px,
            reply,
        } => {
            let result = store_image(blobs_dir, store, &png, width, height, max_px);
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        }
        HistoryCmd::ImageReady {
            png,
            width,
            height,
            fingerprint,
            source_app,
        } => {
            if let Some(stored) = save_blob_hashed(blobs_dir, &fingerprint, &png) {
                let _ = store.insert_image_prehashed_with_source(
                    &fingerprint,
                    png.len() as i64,
                    &stored,
                    width,
                    height,
                    source_app.as_deref(),
                );
            }
        }
        HistoryCmd::TogglePin { id, reply } => {
            let _ = reply.send(store.toggle_pin(id));
        }
        HistoryCmd::Delete { id, reply } => {
            let _ = reply.send(store.delete(id));
        }
        HistoryCmd::DeleteMany { ids, reply } => {
            let _ = reply.send(store.delete_many(&ids));
        }
        HistoryCmd::ClearBefore {
            ts,
            include_pinned,
            reply,
        } => {
            let result = if include_pinned {
                store.clear_before_all(ts)
            } else {
                store.clear_before(ts)
            };
            let _ = reply.send(result);
        }
        HistoryCmd::Sync { reply } => {
            let _ = reply.send(());
        }
    }
}

/// 启动唯一写线程。每个命令处理完后调用 `after_write`（由它做 prune 与节流清理），
/// 因此清理永远排在写任务之后，与写任务串行。
pub fn spawn<F>(
    store: Store,
    rx: Receiver<HistoryCmd>,
    blobs_dir: PathBuf,
    mut after_write: F,
) -> thread::JoinHandle<()>
where
    F: FnMut(&Store) + Send + 'static,
{
    thread::Builder::new()
        .name("clippin-writer".into())
        .spawn(move || {
            while let Ok(cmd) = rx.recv() {
                let is_sync = matches!(cmd, HistoryCmd::Sync { .. });
                apply(&store, &blobs_dir, cmd);
                after_write(&store);
                let _ = is_sync;
            }
        })
        .expect("启动 history 写线程失败")
}

/// 发送命令并在限定时间内等结果（IPC 线程不持锁等待）。
pub fn call_with_timeout<T, F>(tx: &Sender<HistoryCmd>, build: F, timeout: Duration) -> Result<T>
where
    F: FnOnce(Sender<Result<T>>) -> HistoryCmd,
{
    let (reply_tx, reply_rx) = mpsc::channel();
    tx.send(build(reply_tx))
        .map_err(|_| anyhow::anyhow!("历史写线程已退出"))?;
    match reply_rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => Err(anyhow::anyhow!("等待历史写入超时")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "clippin-hist-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Harness {
        dir: PathBuf,
        tx: Sender<HistoryCmd>,
        _handle: Option<thread::JoinHandle<()>>,
    }

    impl Harness {
        fn new(tag: &str, store: Store, after: Option<Arc<Mutex<Vec<usize>>>>) -> Self {
            let dir = temp_dir(tag);
            let blobs = dir.join("blobs");
            let (tx, rx) = mpsc::channel();
            let h = spawn(store, rx, blobs, move |store| {
                if let Some(log) = &after {
                    let count = store.count().unwrap_or(-1) as usize;
                    if let Ok(mut g) = log.lock() {
                        g.push(count);
                    }
                }
            });
            Self {
                dir,
                tx,
                _handle: Some(h),
            }
        }

        fn sync(&self) {
            let (tx, rx) = mpsc::channel();
            self.tx.send(HistoryCmd::Sync { reply: tx }).unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let (tx, rx) = mpsc::channel();
            let _ = self.tx.send(HistoryCmd::Sync { reply: tx });
            let _ = rx.recv_timeout(Duration::from_secs(5));
            drop(self.tx.clone());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn history_serializes_concurrent_pin_and_delete() {
        let dir = temp_dir("concurrent-ops");
        let store = Store::open(&dir.join("clippin.db")).unwrap();
        let h = Harness::new("ops", store, None);
        h.tx.send(HistoryCmd::Text {
            text: "alpha".into(),
            max_bytes: 1024,
            source_app: None,
        })
        .unwrap();
        h.tx.send(HistoryCmd::Text {
            text: "beta".into(),
            max_bytes: 1024,
            source_app: None,
        })
        .unwrap();
        h.sync();

        // 从外部拿到 id：写线程串行后，用只读连接读库
        let ro = Store::open_readonly(&dir.join("clippin.db")).unwrap();
        let items = ro.recent(10).unwrap();
        assert_eq!(items.len(), 2);
        let alpha = items
            .iter()
            .find(|i| i.text.as_deref() == Some("alpha"))
            .unwrap()
            .id;
        let beta = items
            .iter()
            .find(|i| i.text.as_deref() == Some("beta"))
            .unwrap()
            .id;
        drop(ro);

        let tx1 = h.tx.clone();
        let tx2 = h.tx.clone();
        let t1 = thread::spawn(move || {
            call_with_timeout(
                &tx1,
                |reply| HistoryCmd::TogglePin { id: alpha, reply },
                Duration::from_secs(5),
            )
            .unwrap();
        });
        let t2 = thread::spawn(move || {
            call_with_timeout(
                &tx2,
                |reply| HistoryCmd::Delete { id: beta, reply },
                Duration::from_secs(5),
            )
            .unwrap();
        });
        t1.join().unwrap();
        t2.join().unwrap();
        let ro = Store::open_readonly(&dir.join("clippin.db")).unwrap();
        let items = ro.recent(10).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, alpha);
        assert!(items[0].pinned);
        drop(ro);
        drop(dir);
    }

    #[test]
    fn history_concurrent_same_image_keeps_single_row() {
        let dir = temp_dir("same-image");
        let store = Store::open(&dir.join("clippin.db")).unwrap();
        let h = Harness::new("same-image", store, None);
        let png = b"identical-content-bytes".to_vec();
        for _ in 0..2 {
            let (tx, rx) = mpsc::channel();
            h.tx.send(HistoryCmd::Image {
                png: png.clone(),
                width: 64,
                height: 32,
                max_px: 4096,
                reply: Some(tx),
            })
            .unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        }
        h.sync();
        let ro = Store::open_readonly(&dir.join("clippin.db")).unwrap();
        assert_eq!(ro.count().unwrap(), 1, "同图并发写入只保留一条");
        drop(ro);
    }

    #[test]
    fn history_sweep_runs_after_each_write_in_order() {
        let dir = temp_dir("sweep-order");
        let store = Store::open(&dir.join("clippin.db")).unwrap();
        let log = Arc::new(Mutex::new(Vec::<usize>::new()));
        let h = Harness::new("sweep", store, Some(log.clone()));
        h.tx.send(HistoryCmd::Text {
            text: "one".into(),
            max_bytes: 1024,
            source_app: None,
        })
        .unwrap();
        h.tx.send(HistoryCmd::Text {
            text: "two".into(),
            max_bytes: 1024,
            source_app: None,
        })
        .unwrap();
        h.sync();
        let recorded = log.lock().unwrap().clone();
        // Sync 也会触发 after_write，因此包含最后一个计数；写入顺序必须是 1 → 2
        assert!(recorded.len() >= 2, "{recorded:?}");
        assert_eq!(recorded[0], 1, "清理必须发生在第一次写入之后: {recorded:?}");
        assert_eq!(recorded[1], 2, "清理必须发生在第二次写入之后: {recorded:?}");
    }

    #[test]
    fn history_write_failure_propagates_error() {
        let dir = temp_dir("write-fail");
        let db = dir.join("clippin.db");
        {
            let _store = Store::open(&db).unwrap();
        }
        // 用只读连接充当写库：任何 UPDATE 都会失败，模拟写失败
        let ro = Store::open_readonly(&db).unwrap();
        let h = Harness::new("fail", ro, None);
        let err = call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::TogglePin { id: 1, reply },
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(
            !err.to_string().is_empty(),
            "写失败必须返回错误，不能报成功"
        );
    }

    #[test]
    fn history_pin_delete_many_and_clear() {
        let dir = temp_dir("pin-delete");
        let db = dir.join("clippin.db");
        let store = Store::open(&db).unwrap();
        let h = Harness::new("pin-delete", store, None);
        for t in ["a", "b", "c"] {
            h.tx.send(HistoryCmd::Text {
                text: t.into(),
                max_bytes: 1024,
                source_app: None,
            })
            .unwrap();
        }
        h.sync();
        let ro = Store::open_readonly(&db).unwrap();
        let items = ro.recent(10).unwrap();
        drop(ro);
        let id_of = |t: &str| {
            items
                .iter()
                .find(|i| i.text.as_deref() == Some(t))
                .unwrap()
                .id
        };
        let a = id_of("a");
        let b = id_of("b");
        call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::TogglePin { id: a, reply },
            Duration::from_secs(5),
        )
        .unwrap();
        let n = call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::DeleteMany {
                ids: vec![b, id_of("c")],
                reply,
            },
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(n, 2);
        h.sync();
        let ro = Store::open_readonly(&db).unwrap();
        let left = ro.recent(10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, a);
        assert!(left[0].pinned);
        drop(ro);
    }

    #[test]
    fn history_clear_before_respects_pinned_flag() {
        let dir = temp_dir("clear-before");
        let db = dir.join("clippin.db");
        let store = Store::open(&db).unwrap();
        let h = Harness::new("clear", store, None);
        for t in ["keep", "drop1", "drop2"] {
            h.tx.send(HistoryCmd::Text {
                text: t.into(),
                max_bytes: 1024,
                source_app: None,
            })
            .unwrap();
        }
        h.sync();
        let ro = Store::open_readonly(&db).unwrap();
        let keep = ro
            .recent(10)
            .unwrap()
            .into_iter()
            .find(|i| i.text.as_deref() == Some("keep"))
            .unwrap()
            .id;
        drop(ro);
        call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::TogglePin { id: keep, reply },
            Duration::from_secs(5),
        )
        .unwrap();

        // 不含置顶：只删两条非置顶
        let removed = call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::ClearBefore {
                ts: 0,
                include_pinned: false,
                reply,
            },
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(removed, 2);
        let ro = Store::open_readonly(&db).unwrap();
        assert_eq!(ro.count().unwrap(), 1);
        drop(ro);

        // 再插一条普通项；含置顶清除必须连置顶一起删
        h.tx.send(HistoryCmd::Text {
            text: "new".into(),
            max_bytes: 1024,
            source_app: None,
        })
        .unwrap();
        h.sync();
        let removed = call_with_timeout(
            &h.tx,
            |reply| HistoryCmd::ClearBefore {
                ts: 0,
                include_pinned: true,
                reply,
            },
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(removed, 2);
        let ro = Store::open_readonly(&db).unwrap();
        assert_eq!(ro.count().unwrap(), 0);
        drop(ro);
    }
}
