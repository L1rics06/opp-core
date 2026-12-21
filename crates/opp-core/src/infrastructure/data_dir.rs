//! 数据目录独占锁：同一目录同时只允许一个 opp-core 进程。

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

fn held() -> &'static Mutex<HashSet<PathBuf>> {
    static HELD: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashSet::new()))
}

fn in_use_error(data_dir: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "数据目录已被另一个 opp-core 进程使用：{}",
            data_dir.display()
        ),
    )
}

/// 已加锁的数据目录；Drop 时解锁并从进程内登记中移除，不删除锁文件。
#[derive(Debug)]
pub(crate) struct DataDirLock {
    closing: AtomicBool,
    file: File,
    path: PathBuf,
}

impl DataDirLock {
    /// 对 `<data_dir>/core.lock` 加独占锁；目录已被本进程或其他进程持有时失败。
    pub fn acquire(data_dir: &Path) -> io::Result<Self> {
        let path = data_dir.canonicalize()?.join("core.lock");
        let mut held = match held().lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if held.contains(&path) {
            return Err(in_use_error(data_dir));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(in_use_error(data_dir)),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
        held.insert(path.clone());
        Ok(Self {
            file,
            path,
            closing: AtomicBool::new(false),
        })
    }
}

/// Core 装配出的持久化服务共享文件锁。兼容单独构造服务的旧宿主和测试。
#[derive(Clone, Default)]
pub(crate) struct DirectoryAccess(Option<Arc<DataDirLock>>);

impl DirectoryAccess {
    pub(crate) fn acquire(path: &Path) -> crate::CommandResult<Self> {
        let lock = DataDirLock::acquire(path)
            .map_err(|e| crate::CommandError::from_error("DATA_DIR_LOCK_FAILED", e))?;
        Ok(Self(Some(Arc::new(lock))))
    }

    pub(crate) fn close(&self) {
        if let Some(lock) = &self.0 {
            lock.closing.store(true, Ordering::Release);
        }
    }

    /// 在各自的持久化锁内检查，避免等待写锁时错过退出信号。
    pub(crate) fn ensure_writable(&self) -> crate::CommandResult<()> {
        if self
            .0
            .as_ref()
            .is_some_and(|lock| lock.closing.load(Ordering::Acquire))
        {
            return Err(crate::lifecycle::stopping());
        }
        Ok(())
    }
}

impl Drop for DataDirLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        let mut held = match held().lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        held.remove(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::DataDirLock;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oppcore-cli-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Windows 的锁释放是异步的，删除目录前稍等片刻；失败只影响临时目录清理。
    fn cleanup(dir: &PathBuf) {
        drop(fs::remove_dir_all(dir));
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn second_lock_on_same_dir_fails() {
        let dir = temp_dir("lock-second");
        let _lock = DataDirLock::acquire(&dir).unwrap();
        let error = DataDirLock::acquire(&dir).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        let message = error.to_string();
        assert!(message.contains("数据目录已被另一个 opp-core 进程使用"));
        assert!(message.contains(&dir.to_string_lossy().to_string()));
        drop(_lock);
        cleanup(&dir);
    }

    #[test]
    fn lock_is_released_on_drop() {
        let dir = temp_dir("lock-release");
        let lock = DataDirLock::acquire(&dir).unwrap();
        drop(lock);
        let again = DataDirLock::acquire(&dir).unwrap();
        drop(again);
        cleanup(&dir);
    }

    #[test]
    fn different_dirs_are_independent() {
        let first = temp_dir("lock-first");
        let second = temp_dir("lock-other");
        let a = DataDirLock::acquire(&first).unwrap();
        let b = DataDirLock::acquire(&second).unwrap();
        drop(a);
        drop(b);
        cleanup(&first);
        cleanup(&second);
    }
}
