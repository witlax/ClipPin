use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{ensure, Context, Result};

const MIN_AGE: Duration = Duration::from_secs(120);

fn owned_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".png")?;
    (stem.len() == 16
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(name)
}

// 原图和缩略图共用同一个文件名。任一引用无法识别时不能推断孤儿。
fn references(blobs: &Path, rows: Vec<String>) -> Result<HashSet<String>> {
    let mut live = HashSet::with_capacity(rows.len());
    for row in rows {
        let path = Path::new(&row);
        let name = owned_name(path).context("图片引用名称异常")?;
        ensure!(
            path.parent() == Some(blobs) && row.ends_with(name),
            "图片引用路径异常"
        );
        live.insert(name.to_owned());
    }
    Ok(live)
}

fn checked_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    Some(meta)
}

fn safe_dir(dir: &Path) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    let ancestors: Vec<_> = dir.ancestors().collect();
    ancestors
        .into_iter()
        .rev()
        .all(|path| checked_metadata(path).is_some_and(|meta| meta.is_dir()))
}

#[derive(PartialEq, Eq)]
struct Stamp {
    len: u64,
    created: SystemTime,
    modified: SystemTime,
}

fn old_file(path: &Path, now: SystemTime) -> Option<Stamp> {
    let meta = checked_metadata(path)?;
    if !meta.is_file() {
        return None;
    }
    let created = meta.created().ok()?;
    let modified = meta.modified().ok()?;
    if now.duration_since(created.max(modified)).ok()? < MIN_AGE {
        return None;
    }
    Some(Stamp {
        len: meta.len(),
        created,
        modified,
    })
}

fn candidates(dirs: [&Path; 2], live: &HashSet<String>, now: SystemTime) -> Vec<(PathBuf, Stamp)> {
    let mut pending = Vec::new();
    for dir in dirs {
        if !safe_dir(dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = owned_name(&path) else {
                continue;
            };
            if live.contains(name) {
                continue;
            }
            if let Some(stamp) = old_file(&path, now) {
                pending.push((path, stamp));
            }
        }
    }
    pending
}

fn remove_unchanged(pending: Vec<(PathBuf, Stamp)>, now: SystemTime) -> usize {
    let mut removed = 0;
    for (path, expected) in pending {
        if path.parent().is_some_and(safe_dir)
            && old_file(&path, now) == Some(expected)
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

pub(super) fn sweep(
    blobs: &Path,
    thumbs: &Path,
    now: SystemTime,
    mut read: impl FnMut() -> Result<Vec<String>>,
) -> Result<usize> {
    let live = references(blobs, read()?)?;
    let pending = candidates([blobs, thumbs], &live, now);
    // 列目录期间引用若有变化，整批候选作废，留待下次清理。
    if pending.is_empty() || live != references(blobs, read()?)? {
        return Ok(0);
    }
    Ok(remove_unchanged(pending, now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const IMAGE: &str = "0123456789abcdef.png";

    struct Files {
        root: PathBuf,
        blobs: PathBuf,
        thumbs: PathBuf,
    }

    impl Files {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "clippin-cleanup-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&root).unwrap();
            let blobs = root.join("blobs");
            let thumbs = root.join("thumbs");
            for dir in [&blobs, &thumbs] {
                fs::create_dir(dir).unwrap();
                fs::write(dir.join(IMAGE), b"test").unwrap();
            }
            Self {
                root,
                blobs,
                thumbs,
            }
        }

        fn old(&self) -> SystemTime {
            SystemTime::now() + Duration::from_secs(300)
        }

        fn reference(&self) -> String {
            self.blobs.join(IMAGE).to_str().unwrap().to_owned()
        }

        fn assert_intact(&self) {
            for dir in [&self.blobs, &self.thumbs] {
                assert_eq!(fs::read(dir.join(IMAGE)).unwrap(), b"test");
            }
        }

        fn run(&self, read: impl FnMut() -> Result<Vec<String>>) -> Result<usize> {
            sweep(&self.blobs, &self.thumbs, self.old(), read)
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn cleanup_query_error_deletes_nothing() {
        let files = Files::new();
        assert!(files.run(|| anyhow::bail!("查询失败")).is_err());
        files.assert_intact();
    }

    #[test]
    fn cleanup_bad_row_deletes_nothing() {
        let files = Files::new();
        let result = files.run(|| {
            [Ok("first".to_owned()), Err(anyhow::anyhow!("行解码失败"))]
                .into_iter()
                .collect()
        });
        assert!(result.is_err());
        files.assert_intact();
    }

    #[test]
    fn cleanup_invalid_reference_deletes_nothing() {
        let files = Files::new();
        assert!(files.run(|| Ok(vec!["unknown.png".into()])).is_err());
        files.assert_intact();
    }

    #[test]
    fn cleanup_empty_store_removes_old_orphans() {
        let files = Files::new();
        assert_eq!(files.run(|| Ok(vec![])).unwrap(), 2);
        for dir in [&files.blobs, &files.thumbs] {
            assert!(!dir.join(IMAGE).exists());
        }
    }

    #[test]
    fn cleanup_reference_keeps_original_and_thumbnail() {
        let files = Files::new();
        assert_eq!(files.run(|| Ok(vec![files.reference()])).unwrap(), 0);
        files.assert_intact();
    }

    #[test]
    fn cleanup_recent_and_future_files_stay() {
        let files = Files::new();
        let now = SystemTime::now();
        for time in [
            now + Duration::from_secs(110),
            now - Duration::from_secs(30),
        ] {
            let count = sweep(&files.blobs, &files.thumbs, time, || Ok(vec![])).unwrap();
            assert_eq!(count, 0);
            files.assert_intact();
        }
    }

    #[test]
    fn cleanup_skips_unowned_names_and_directories() {
        let files = Files::new();
        let names = [
            "notes.png",
            "1123456789ABCDEF.png",
            "0123456789abcde.png",
            "0123456789abcdef0.png",
            "0123456789abcdef.png.tmp",
            "0123456789abcdef.jpg",
        ];
        for name in names {
            fs::write(files.blobs.join(name), b"other").unwrap();
        }
        let dir = files.thumbs.join("fedcba9876543210.png");
        fs::create_dir(&dir).unwrap();
        assert_eq!(files.run(|| Ok(vec![])).unwrap(), 2);
        for name in names {
            assert_eq!(fs::read(files.blobs.join(name)).unwrap(), b"other");
        }
        assert!(dir.is_dir());
    }

    #[test]
    fn cleanup_failed_recheck_deletes_nothing() {
        let files = Files::new();
        let mut calls = 0;
        let result = files.run(|| {
            calls += 1;
            if calls == 2 {
                anyhow::bail!("复核失败");
            }
            Ok(vec![])
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
        files.assert_intact();
    }

    #[test]
    fn cleanup_new_reference_cancels_stale_candidates() {
        let files = Files::new();
        let mut calls = 0;
        let count = files.run(|| {
            calls += 1;
            Ok(if calls == 1 {
                vec![]
            } else {
                vec![files.reference()]
            })
        });
        assert_eq!(count.unwrap(), 0);
        files.assert_intact();
    }

    #[test]
    fn cleanup_rechecks_changed_or_missing_metadata() {
        let files = Files::new();
        let path = files.blobs.join(IMAGE);
        let mut calls = 0;
        let count = files.run(|| {
            calls += 1;
            if calls == 2 {
                fs::write(&path, b"changed")?;
                fs::remove_file(files.thumbs.join(IMAGE))?;
            }
            Ok(vec![])
        });
        assert_eq!(count.unwrap(), 0);
        assert_eq!(fs::read(path).unwrap(), b"changed");
    }
}
