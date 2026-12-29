//! 剪贴板图片异步处理队列（005）。
//!
//! - 消息线程只做「快速拷贝 CF_DIB 字节快照并释放剪贴板」，随后入队；解码、像素指纹、
//!   降采样与 PNG 编码都在独立的 image worker 线程完成，不再阻塞热键分发；
//! - 队列按张数（最多 3 张）与总字节（最多 128 MiB）限流；单张超预算单独拒绝，
//!   调用方负责给出明确提示，不静默丢弃、不阻塞调用线程；
//! - 文本/文件走 history 写线程的独立通道，不受图片处理积压影响。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

pub const MAX_QUEUE_IMAGES: usize = 3;
pub const MAX_QUEUE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedImage {
    pub id: u64,
    /// 快照时记录的剪贴板序列号（校对内容归属，后续处理绝不再读剪贴板）。
    pub sequence: u32,
    /// 消息线程拷下来的原始 CF_DIB 字节。
    pub dib: Vec<u8>,
    /// 来源应用进程名（如 `chrome.exe`），供历史记录展示。
    pub source_app: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueueResult {
    Enqueued,
    /// 队列张数或总字节已满。
    Full {
        queued: usize,
        queued_bytes: usize,
    },
    /// 单张图片本身就超过字节预算，无论队列是否为空都拒绝。
    TooLarge {
        bytes: usize,
        limit: usize,
    },
}

impl EnqueueResult {
    pub fn enqueued(&self) -> bool {
        matches!(self, EnqueueResult::Enqueued)
    }
}

/// 纯队列逻辑（无锁、无阻塞，便于单元测试）。
pub struct ImageQueue {
    items: VecDeque<QueuedImage>,
    bytes: usize,
    max_items: usize,
    max_bytes: usize,
}

#[allow(dead_code)]
impl ImageQueue {
    pub fn new(max_items: usize, max_bytes: usize) -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
            max_items,
            max_bytes,
        }
    }

    pub fn with_default_budget() -> Self {
        Self::new(MAX_QUEUE_IMAGES, MAX_QUEUE_BYTES)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn try_enqueue(&mut self, job: QueuedImage) -> EnqueueResult {
        let size = job.dib.len();
        if size > self.max_bytes {
            return EnqueueResult::TooLarge {
                bytes: size,
                limit: self.max_bytes,
            };
        }
        if self.items.len() >= self.max_items || self.bytes.saturating_add(size) > self.max_bytes {
            return EnqueueResult::Full {
                queued: self.items.len(),
                queued_bytes: self.bytes,
            };
        }
        self.bytes += size;
        self.items.push_back(job);
        EnqueueResult::Enqueued
    }

    pub fn pop(&mut self) -> Option<QueuedImage> {
        let job = self.items.pop_front()?;
        self.bytes = self.bytes.saturating_sub(job.dib.len());
        Some(job)
    }

    /// 取消所有尚未开始处理的任务（暂停/关闭记录/退出时调用），返回丢弃张数。
    pub fn cancel_all(&mut self) -> usize {
        let dropped = self.items.len();
        self.items.clear();
        self.bytes = 0;
        dropped
    }
}

/// 跨线程共享队列：`submit` 立即返回（不阻塞消息线程），worker 用 `take` 阻塞等待。
pub struct SharedQueue {
    inner: Mutex<ImageQueue>,
    cv: Condvar,
    closed: AtomicBool,
    next_id: AtomicU64,
}

#[allow(dead_code)]
impl SharedQueue {
    pub fn new(limits: ImageQueue) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(limits),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn with_default_budget() -> Arc<Self> {
        Self::new(ImageQueue::with_default_budget())
    }

    pub fn next_job_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// 提交一张快照（分配单调 id），立即返回限流结果。
    pub fn submit(&self, sequence: u32, dib: Vec<u8>) -> EnqueueResult {
        self.submit_with_source(sequence, dib, None)
    }

    /// 提交带来源应用名的快照（分配单调 id），立即返回限流结果。
    pub fn submit_with_source(
        &self,
        sequence: u32,
        dib: Vec<u8>,
        source_app: Option<String>,
    ) -> EnqueueResult {
        let job = QueuedImage {
            id: self.next_job_id(),
            sequence,
            dib,
            source_app,
        };
        self.submit_job(job)
    }

    pub fn submit_job(&self, job: QueuedImage) -> EnqueueResult {
        let mut queue = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let result = queue.try_enqueue(job);
        if result.enqueued() {
            self.cv.notify_one();
        }
        result
    }

    /// worker 取下一个任务；队列关闭且为空时返回 None。
    pub fn take(&self) -> Option<QueuedImage> {
        let mut queue = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        loop {
            if let Some(job) = queue.pop() {
                return Some(job);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            queue = match self.cv.wait(queue) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    pub fn cancel_pending(&self) -> usize {
        match self.inner.lock() {
            Ok(mut queue) => queue.cancel_all(),
            Err(poisoned) => poisoned.into_inner().cancel_all(),
        }
    }

    pub fn queued(&self) -> (usize, usize) {
        match self.inner.lock() {
            Ok(queue) => (queue.len(), queue.bytes()),
            Err(poisoned) => {
                let queue = poisoned.into_inner();
                (queue.len(), queue.bytes())
            }
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.cv.notify_all();
    }
}

/// 启动独立图片处理线程：按 FIFO 顺序处理任务，队列关闭后退出。
pub fn spawn_worker<F>(queue: Arc<SharedQueue>, process: F) -> JoinHandle<()>
where
    F: Fn(QueuedImage) + Send + 'static,
{
    thread::Builder::new()
        .name("clippin-image".into())
        .spawn(move || {
            while let Some(job) = queue.take() {
                process(job);
            }
        })
        .expect("启动图片处理线程失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn job(id: u64, seq: u32, bytes: usize) -> QueuedImage {
        QueuedImage {
            id,
            sequence: seq,
            dib: vec![0u8; bytes],
            source_app: None,
        }
    }

    #[test]
    fn image_queue_enqueues_and_pops_fifo() {
        let mut q = ImageQueue::with_default_budget();
        assert_eq!(q.try_enqueue(job(1, 10, 100)), EnqueueResult::Enqueued);
        assert_eq!(q.try_enqueue(job(2, 11, 200)), EnqueueResult::Enqueued);
        assert_eq!(q.try_enqueue(job(3, 12, 300)), EnqueueResult::Enqueued);
        assert_eq!(q.len(), 3);
        assert_eq!(q.bytes(), 600);
        let first = q.pop().unwrap();
        let second = q.pop().unwrap();
        let third = q.pop().unwrap();
        assert_eq!(
            (first.id, first.sequence),
            (1, 10),
            "必须保持入队顺序（FIFO）"
        );
        assert_eq!((second.id, second.sequence), (2, 11));
        assert_eq!((third.id, third.sequence), (3, 12));
        assert!(q.is_empty());
        assert_eq!(q.bytes(), 0, "全部取出后字节计数归零");
    }

    #[test]
    fn image_queue_rejects_when_count_or_total_bytes_full() {
        // 张数上限：最多 3 张
        let mut q = ImageQueue::new(MAX_QUEUE_IMAGES, MAX_QUEUE_BYTES);
        for i in 0..3 {
            assert!(q.try_enqueue(job(i, i as u32, 4)).enqueued());
        }
        match q.try_enqueue(job(99, 9, 4)) {
            EnqueueResult::Full { queued, .. } => assert_eq!(queued, 3),
            other => panic!("第 4 张必须被积压上限拒绝: {other:?}"),
        }
        assert_eq!(q.len(), 3, "被拒绝的任务不能进队列");

        // 总字节上限：60 + 50 > 100 时第二张拒绝；取走第一张后可以入队
        let mut q = ImageQueue::new(10, 100);
        assert!(q.try_enqueue(job(1, 1, 60)).enqueued());
        assert!(matches!(
            q.try_enqueue(job(2, 2, 50)),
            EnqueueResult::Full { .. }
        ));
        assert_eq!(q.len(), 1);
        let _ = q.pop();
        assert!(q.try_enqueue(job(3, 3, 50)).enqueued());
        assert_eq!(q.bytes(), 50);
    }

    #[test]
    fn image_queue_rejects_single_too_large_explicitly() {
        let mut q = ImageQueue::new(MAX_QUEUE_IMAGES, 100);
        match q.try_enqueue(job(1, 1, 101)) {
            EnqueueResult::TooLarge { bytes, limit } => {
                assert_eq!(
                    (bytes, limit),
                    (101, 100),
                    "单张超预算必须明确返回尺寸与上限"
                );
            }
            other => panic!("单张超预算应被单独拒绝: {other:?}"),
        }
        assert!(q.is_empty(), "单张超预算不占用队列额度");
        assert_eq!(q.bytes(), 0);
        // 默认预算符合计划：最多 3 张且总计不超过 128 MiB
        assert_eq!(MAX_QUEUE_IMAGES, 3);
        assert_eq!(MAX_QUEUE_BYTES, 128 * 1024 * 1024);
        let mut def = ImageQueue::with_default_budget();
        assert!(matches!(
            def.try_enqueue(job(2, 2, MAX_QUEUE_BYTES + 1)),
            EnqueueResult::TooLarge { .. }
        ));
        assert_eq!(MAX_QUEUE_BYTES + 1, 134_217_729);
    }

    #[test]
    fn image_queue_cancel_pending_drops_jobs_and_resets_bytes() {
        let shared = SharedQueue::with_default_budget();
        assert!(shared.submit(1, vec![1u8; 100]).enqueued());
        assert!(shared.submit(2, vec![2u8; 200]).enqueued());
        assert_eq!(shared.queued(), (2, 300));
        let dropped = shared.cancel_pending();
        assert_eq!(dropped, 2);
        assert_eq!(shared.queued(), (0, 0), "取消后字节计数必须清零");
        shared.close();
        assert!(shared.take().is_none(), "取消后的任务不能再被处理");
        // 取消后新的任务可以正常入队
        let shared2 = SharedQueue::with_default_budget();
        assert!(shared2.submit(3, vec![3u8; 50]).enqueued());
        assert_eq!(shared2.queued().0, 1);
    }

    #[test]
    fn image_queue_worker_processes_in_order() {
        let shared = SharedQueue::with_default_budget();
        let done = Arc::new(Mutex::new(Vec::<u64>::new()));
        let done_clone = done.clone();
        let handle = spawn_worker(shared.clone(), move |job| {
            done_clone.lock().unwrap().push(job.id);
        });
        for seq in 0..3u32 {
            assert!(shared.submit(seq, vec![seq as u8; 16]).enqueued());
        }
        let started = Instant::now();
        loop {
            if done.lock().unwrap().len() == 3 {
                break;
            }
            if started.elapsed() > Duration::from_secs(5) {
                panic!("worker 未在 5 秒内处理完 3 张图片");
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *done.lock().unwrap(),
            vec![1, 2, 3],
            "处理顺序必须与入队一致"
        );
        shared.close();
        handle.join().unwrap();
    }

    #[test]
    fn image_queue_text_ingest_not_blocked_by_slow_image_worker() {
        use crate::history::{self, HistoryCmd};
        use clippin_core::db::Store;
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("clippin-iq-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("clippin.db");
        let blobs = dir.join("blobs");
        let store = Store::open(&db).unwrap();

        // history 写线程（文本走这里）
        let (txt_tx, rx) = mpsc::channel::<HistoryCmd>();
        let hist = history::spawn(store, rx, blobs, |_s| {});
        // 图片 worker：第一张图卡在 release 信号上，模拟慢解码
        let shared = SharedQueue::with_default_budget();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let q = shared.clone();
        let worker = thread::spawn(move || {
            let _hold = q.take();
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        assert!(shared.submit(1, vec![9u8; 64]).enqueued());
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // image worker 被卡住时，文本仍必须很快写入历史库（独立通道，不被图片积压阻塞）
        let started = Instant::now();
        txt_tx
            .send(HistoryCmd::Text {
                text: "text while image worker is busy".into(),
                max_bytes: 4096,
                source_app: None,
            })
            .unwrap();
        let (sync_tx, sync_rx) = mpsc::channel();
        txt_tx.send(HistoryCmd::Sync { reply: sync_tx }).unwrap();
        sync_rx.recv_timeout(Duration::from_millis(800)).unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(800),
            "文本入库不能被图片处理阻塞"
        );
        {
            let ro = Store::open_readonly(&db).unwrap();
            assert_eq!(ro.count().unwrap(), 1, "文本必须已入库");
        }

        let _ = release_tx.send(());
        worker.join().unwrap();
        shared.close();
        drop(txt_tx);
        let _ = hist;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
