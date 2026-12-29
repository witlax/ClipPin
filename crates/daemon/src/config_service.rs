//! 配置中心（daemon 侧）：唯一写入者、字段级补丁、版本冲突、失败回滚。
//!
//! - 设置页发送 `(base_rev, patch)`，只携带改动字段；
//! - base_rev 与当前修订不一致时返回当前快照供合并重试；
//! - 应用前先校验并 prepare（试注册热键 / 同步开机项），失败恢复旧状态；
//! - 提交采用同目录临时文件 + 原子替换；失败回滚并保留旧配置；
//! - IPC 线程等待消息线程的真实应用结果，带超时、不持锁等待。

use std::sync::mpsc::Receiver;
use std::time::Duration;

use anyhow::Result;
use clippin_core::config::{self, Config};

/// 应用配置的结果（错误分类，便于调用方决定是否合并重试）。
#[derive(Debug)]
pub enum ApplyError {
    /// 版本过期：附带当前快照供合并。
    Conflict {
        current_rev: u64,
        current_toml: String,
    },
    /// 补丁本身不合法（未知字段、类型错误、取值非法）。
    Rejected(String),
    /// 校验通过但应用/落盘失败，已回滚；旧配置继续生效。
    ApplyFailed(String),
}

impl ApplyError {
    pub fn message(&self) -> String {
        match self {
            ApplyError::Conflict { current_rev, .. } => {
                format!("配置版本已过期（当前 rev={current_rev}），需要合并后重试")
            }
            ApplyError::Rejected(reason) | ApplyError::ApplyFailed(reason) => reason.clone(),
        }
    }
}

/// 由运行环境实现的应用动作（测试用假实现）。
#[allow(dead_code)]
pub trait ConfigEnv {
    /// 准备新配置：试注册热键等；返回 Err 时调用方会触发 rollback。
    fn prepare(&mut self, next: &Config, old: &Config) -> Result<()>;
    /// 提交新配置：原子写配置、更新缓存等。
    fn commit(&mut self, next: &Config) -> Result<()>;
    /// 回滚到旧配置（恢复热键注册、开机项、旧文件）。
    fn rollback(&mut self, old: &Config);
}

pub struct ConfigService {
    current: Config,
    rev: u64,
}

impl ConfigService {
    pub fn new(current: Config, rev: u64) -> Self {
        Self { current, rev }
    }

    #[allow(dead_code)]
    pub fn current(&self) -> &Config {
        &self.current
    }

    #[allow(dead_code)]
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// 外部文件重载（ReloadConfig）后替换当前值，并推进修订号使旧设置页快照失效。
    pub fn replace_current(&mut self, config: Config) -> u64 {
        self.current = config;
        self.rev += 1;
        self.rev
    }

    /// 当前生效快照（TOML）。
    pub fn snapshot(&self) -> Result<(u64, String)> {
        Ok((self.rev, config::config_to_toml(&self.current)?))
    }

    /// 只做版本检查 + 合并且校验，不改状态、不做副作用。
    pub fn check_patch(
        &self,
        base_rev: u64,
        patch: &str,
    ) -> std::result::Result<Config, ApplyError> {
        if base_rev != self.rev {
            return Err(self.conflict());
        }
        config::merge_patch(&self.current, patch)
            .map_err(|err| ApplyError::Rejected(format!("{err:#}")))
    }

    fn conflict(&self) -> ApplyError {
        let toml = config::config_to_toml(&self.current).unwrap_or_default();
        ApplyError::Conflict {
            current_rev: self.rev,
            current_toml: toml,
        }
    }

    /// 完整应用：校验 → prepare → commit；任一步失败都回滚，旧配置保持生效。
    #[allow(dead_code)]
    pub fn apply_patch(
        &mut self,
        base_rev: u64,
        patch: &str,
        env: &mut dyn ConfigEnv,
    ) -> std::result::Result<u64, ApplyError> {
        let next = self.check_patch(base_rev, patch)?;
        if let Err(err) = env.prepare(&next, &self.current) {
            env.rollback(&self.current);
            return Err(ApplyError::ApplyFailed(format!(
                "应用失败，已恢复旧设置：{err:#}"
            )));
        }
        if let Err(err) = env.commit(&next) {
            env.rollback(&self.current);
            return Err(ApplyError::ApplyFailed(format!(
                "写入失败，已恢复旧设置：{err:#}"
            )));
        }
        self.current = next;
        self.rev += 1;
        Ok(self.rev)
    }

    /// 消息线程确认应用成功后再推进修订与内存状态（IPC 线程调用）。
    pub fn finish_apply(
        &mut self,
        next: Config,
        base_rev: u64,
    ) -> std::result::Result<u64, ApplyError> {
        if base_rev != self.rev {
            return Err(self.conflict());
        }
        self.current = next;
        self.rev += 1;
        Ok(self.rev)
    }
}

/// 一次配置应用请求的线程间回执。
#[allow(dead_code)]
pub type ApplyReply = std::result::Result<u64, ApplyError>;

/// IPC 线程发送应用请求并等待消息线程结果（带超时；不持锁等待）。
#[allow(dead_code)]
pub fn wait_reply(rx: &Receiver<ApplyReply>, timeout: Duration) -> ApplyReply {
    match rx.recv_timeout(timeout) {
        Ok(reply) => reply,
        Err(_) => Err(ApplyError::ApplyFailed(
            "应用配置超时，已保持旧设置".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    use anyhow::anyhow;

    #[derive(Default)]
    struct FakeEnv {
        prepare_fail: Option<String>,
        commit_fail: Option<String>,
        log: Vec<String>,
        prepared: Vec<Config>,
        committed: Vec<Config>,
        rolled_back: Vec<Config>,
    }

    impl ConfigEnv for FakeEnv {
        fn prepare(&mut self, next: &Config, _old: &Config) -> Result<()> {
            self.log.push("prepare".into());
            self.prepared.push(next.clone());
            if let Some(reason) = &self.prepare_fail {
                return Err(anyhow!("{reason}"));
            }
            Ok(())
        }

        fn commit(&mut self, next: &Config) -> Result<()> {
            self.log.push("commit".into());
            self.committed.push(next.clone());
            if let Some(reason) = &self.commit_fail {
                return Err(anyhow!("{reason}"));
            }
            Ok(())
        }

        fn rollback(&mut self, old: &Config) {
            self.log.push("rollback".into());
            self.rolled_back.push(old.clone());
        }
    }

    fn svc() -> ConfigService {
        ConfigService::new(Config::default(), 3)
    }

    #[test]
    fn config_apply_conflict_returns_current_snapshot() {
        let mut s = svc();
        let mut env = FakeEnv::default();
        let err = s
            .apply_patch(2, "panel_font_size = 16.0\n", &mut env)
            .unwrap_err();
        match err {
            ApplyError::Conflict {
                current_rev,
                current_toml,
            } => {
                assert_eq!(current_rev, 3);
                let snap: Config = clippin_core::config::from_toml(&current_toml).unwrap();
                assert_eq!(snap, Config::default());
            }
            other => panic!("应返回冲突快照: {other:?}"),
        }
        assert_eq!(s.rev(), 3);
        assert!(env.log.is_empty(), "冲突时不能执行任何副作用");
    }

    #[test]
    fn config_apply_swaps_two_global_hotkeys() {
        let mut s = svc();
        let old = s.current().clone();
        let patch = format!(
            "hotkey = \"{}\"\nsearch_hotkey = \"{}\"\n",
            old.search_hotkey, old.hotkey
        );
        let mut env = FakeEnv::default();
        let rev = s.apply_patch(3, &patch, &mut env).unwrap();
        assert_eq!(rev, 4);
        assert_eq!(s.current().hotkey, "Ctrl+Shift+F");
        assert_eq!(s.current().search_hotkey, "Ctrl+Shift+V");
        assert_eq!(env.log, vec!["prepare", "commit"]);
        assert_eq!(env.committed[0].hotkey, "Ctrl+Shift+F");
    }

    #[test]
    fn config_apply_rejects_duplicate_win_and_unknown_fields() {
        let mut s = svc();
        let mut env = FakeEnv::default();
        // 第三个全局键与第一个重复
        let err = s
            .apply_patch(3, "search_hotkey = \"Ctrl+Shift+V\"\n", &mut env)
            .unwrap_err();
        assert!(matches!(err, ApplyError::Rejected(_)), "{err:?}");
        // 本地快捷键里的 Win 修饰键不能被静默忽略
        let err = s
            .apply_patch(3, "key_pin = \"Win+S\"\n", &mut env)
            .unwrap_err();
        assert!(matches!(err, ApplyError::Rejected(_)), "{err:?}");
        // 未知字段
        let err = s.apply_patch(3, "nope = 1\n", &mut env).unwrap_err();
        assert!(matches!(err, ApplyError::Rejected(_)), "{err:?}");
        assert_eq!(s.rev(), 3);
        assert!(env.log.is_empty());
    }

    #[test]
    fn config_apply_rolls_back_when_prepare_fails() {
        let mut s = svc();
        let old = s.current().clone();
        let mut env = FakeEnv {
            prepare_fail: Some("热键被其他程序占用".into()),
            ..Default::default()
        };
        let err = s
            .apply_patch(3, "hotkey = \"Ctrl+Alt+P\"\n", &mut env)
            .unwrap_err();
        match err {
            ApplyError::ApplyFailed(reason) => assert!(reason.contains("旧设置"), "{reason}"),
            other => panic!("应返回应用失败: {other:?}"),
        }
        assert_eq!(env.log, vec!["prepare", "rollback"]);
        assert_eq!(env.rolled_back[0], old);
        assert_eq!(s.current(), &old, "失败后必须保持旧配置生效");
        assert_eq!(s.rev(), 3);
    }

    #[test]
    fn config_apply_rolls_back_when_commit_fails() {
        let mut s = svc();
        let old = s.current().clone();
        let mut env = FakeEnv {
            commit_fail: Some("磁盘只读".into()),
            ..Default::default()
        };
        let err = s
            .apply_patch(3, "theme = \"dark\"\n", &mut env)
            .unwrap_err();
        assert!(matches!(err, ApplyError::ApplyFailed(_)), "{err:?}");
        assert_eq!(env.log, vec!["prepare", "commit", "rollback"]);
        assert_eq!(env.rolled_back[0], old);
        assert_eq!(s.current().theme, "system");
        assert_eq!(s.rev(), 3);
    }

    #[test]
    fn config_apply_stale_revision_rejected() {
        let mut s = svc();
        let mut env = FakeEnv::default();
        assert!(s
            .apply_patch(3, "panel_font_size = 15.0\n", &mut env)
            .is_ok());
        let err = s
            .apply_patch(3, "panel_font_size = 16.0\n", &mut env)
            .unwrap_err();
        assert!(
            matches!(err, ApplyError::Conflict { current_rev: 4, .. }),
            "{err:?}"
        );
        assert_eq!(s.rev(), 4);
        assert_eq!(s.current().panel_font_size, 15.0);
    }

    #[test]
    fn config_apply_times_out_without_blocking() {
        let (tx, rx) = mpsc::channel::<ApplyReply>();
        // 消息线程迟迟不回执
        let started = std::time::Instant::now();
        let reply = wait_reply(&rx, Duration::from_millis(60));
        let elapsed = started.elapsed();
        match reply {
            Err(ApplyError::ApplyFailed(reason)) => assert!(reason.contains("超时"), "{reason}"),
            other => panic!("应超时失败: {other:?}"),
        }
        assert!(elapsed >= Duration::from_millis(50));
        assert!(
            elapsed < Duration::from_secs(2),
            "超时必须及时返回，不能卡住线程"
        );
        // 迟到的回执不会影响新状态：通道仍可正常关闭
        let _ = tx.send(Ok(9));
        drop(tx);
        drop(rx);
    }
}
