//! 收藏夹后台任务（同步、缺谱补齐下载）的取消标志管理。
//!
//! 取消采用协作式：任务在各阶段轮询 `Core` 上的原子标志，
//! 取消时同时联动置位下载队列的取消标志。
use std::sync::atomic::Ordering;

use crate::error::{CommandError, CommandResult};

/// 长任务在各阶段开始前轮询：已被取消则返回 `COLLECTION_TASK_CANCELLED`。
pub(super) fn ensure_collection_task_active(core: &crate::Core) -> CommandResult<()> {
    crate::features::beatmap_import::check_cancel(&core.collection_task_cancel)
}

/// 开始一个可取消的异步流程：重置取消标志。
pub fn begin_collection_task(core: &crate::Core) {
    core.collection_task_cancel.store(false, Ordering::Relaxed);
}

/// 请求取消正在进行的收藏夹任务，并联动取消在跑的谱面下载队列。
pub fn cancel_collection_task(core: &crate::Core) -> CommandResult<()> {
    core.collection_task_cancel.store(true, Ordering::Relaxed);
    if let Some(cancel) = core
        .beatmap_download
        .lock()
        .map_err(|_| CommandError::new("STATE_ERROR", "下载队列状态锁已损坏"))?
        .as_ref()
    {
        cancel.store(true, Ordering::Relaxed);
    }
    Ok(())
}

// 取消标志的生命周期测试：begin 重置、cancel 置位并联动下载队列的取消槽。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_resets_the_flag_and_cancel_sets_it_and_links_the_download_slot() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::Core::new(dir.path()).unwrap();
        core.collection_task_cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            ensure_collection_task_active(&core).unwrap_err().code,
            "COLLECTION_TASK_CANCELLED"
        );
        *core.beatmap_download.lock().unwrap() = Some(std::sync::Arc::new(
            std::sync::atomic::AtomicBool::new(false),
        ));
        begin_collection_task(&core);
        ensure_collection_task_active(&core).unwrap();
        cancel_collection_task(&core).unwrap();
        assert_eq!(
            ensure_collection_task_active(&core).unwrap_err().code,
            "COLLECTION_TASK_CANCELLED"
        );
        let linked = core
            .beatmap_download
            .lock()
            .unwrap()
            .as_ref()
            .map(|cancel| cancel.load(Ordering::Relaxed));
        assert_eq!(linked, Some(true));
    }

    #[test]
    fn cancel_without_a_running_download_queue_still_sets_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::Core::new(dir.path()).unwrap();
        assert!(core.beatmap_download.lock().unwrap().is_none());
        cancel_collection_task(&core).unwrap();
        assert!(core.collection_task_cancel.load(Ordering::Relaxed));
        assert!(core.beatmap_download.lock().unwrap().is_none());
    }
}
