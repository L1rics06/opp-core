//! 长期宿主共用的启动、停止与等待逻辑。一次性命令只构造 Core。
use crate::{
    CommandError, CommandResult, Core,
    features::{account, collections, danser, tablet_driver, tosu},
    infrastructure::tasks,
    runtime,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(crate) struct Lifecycle {
    phase: tokio::sync::Mutex<Phase>,
    background: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
enum Phase {
    #[default]
    New,
    Starting(JoinHandle<CommandResult<()>>),
    Running,
    Stopping(JoinHandle<CommandResult<()>>),
    Stopped(CommandResult<()>),
}

pub(crate) fn stopping() -> CommandError {
    CommandError::new("CORE_STOPPING", "核心正在关闭或已关闭")
}

fn task_error(error: tokio::task::JoinError) -> CommandError {
    CommandError::from_error("CORE_TASK_FAILED", error)
}

impl Core {
    /// 启动监听并等待缓存恢复。重复调用共用一次恢复，可在宿主后台任务中等待。
    /// 单端索引或数据库不可用时仍可启动，具体诊断见 index_load_status 和 storage。
    pub async fn start(self: &Arc<Self>) -> CommandResult<()> {
        let mut phase = self.lifecycle.phase.lock().await;
        self.ensure_active()?;
        if matches!(*phase, Phase::New) {
            let core = Arc::clone(self);
            *phase = Phase::Starting(runtime::spawn(async move {
                let service = Arc::clone(&core.local_analysis);
                let watching = service.clone();
                if !runtime::spawn_blocking(move || watching.start_watchers())
                    .await
                    .map_err(task_error)?
                {
                    let retry = Arc::clone(&service);
                    core.spawn_background(async move {
                        while !retry.is_stopping() {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            let service = retry.clone();
                            if runtime::spawn_blocking(move || service.start_watchers())
                                .await
                                .unwrap_or(false)
                            {
                                break;
                            }
                        }
                    });
                }
                tasks::background("load_cached_indexes", move || service.load_cached_indexes())
                    .await?;
                core.ensure_active()?;
                let status = core.local_analysis.index_load_status()?;
                if let Some(error) = status.error {
                    return Err(CommandError::new("LOCAL_INDEX_RESTORE_FAILED", error));
                }
                Ok(())
            }));
        }
        // 句柄保存在 Core 中，调用方取消等待不会引发第二次启动。
        if let Phase::Starting(task) = &mut *phase {
            let result = task.await.unwrap_or_else(|error| Err(task_error(error)));
            if let Err(error) = result {
                *phase = Phase::New;
                if !self.local_analysis.is_stopping() {
                    self.local_analysis.restore_failed(error.clone());
                }
                return Err(error);
            }
            *phase = Phase::Running;
        }
        self.ensure_active()
    }

    pub(crate) fn ensure_active(&self) -> CommandResult<()> {
        if self.local_analysis.is_stopping() {
            Err(stopping())
        } else {
            Ok(())
        }
    }

    /// 仅用于可直接取消的等待、轮询等任务，不用于磁盘提交。
    pub(crate) fn spawn_background(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self
            .lifecycle
            .background
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !self.local_analysis.is_stopping() {
            tasks.retain(|task| !task.is_finished());
            tasks.push(runtime::spawn(task));
        }
    }

    /// 先通知耗时任务停止，供宿主在停止接收新请求时调用。之后仍须等待 shutdown。
    pub fn request_shutdown(&self) {
        self.directory.close();
        self.local_analysis.request_stop();
        let _ = collections::cancel_collection_task(self);
        let _ = account::oauth::cancel(self);
    }

    /// 停止核心管理的任务，等待提交并关闭索引库。超时后可再次调用等待同一次收尾。
    /// 宿主应先停止接单、收回自有任务，最后释放所有 Core 引用和宿主运行时。
    pub async fn shutdown(self: &Arc<Self>) -> CommandResult<()> {
        self.request_shutdown();
        tokio::time::timeout(Duration::from_secs(15), self.finish_shutdown())
            .await
            .map_err(|_| {
                CommandError::new(
                    "CORE_SHUTDOWN_TIMEOUT",
                    "核心仍有任务未结束，请继续等待关闭",
                )
            })?
    }

    async fn finish_shutdown(self: &Arc<Self>) -> CommandResult<()> {
        let mut phase = self.lifecycle.phase.lock().await;
        if let Phase::Stopped(result) = &*phase {
            return result.clone();
        }
        if let Phase::Starting(task) = &mut *phase {
            let _ = task.await;
        }
        if !matches!(*phase, Phase::Stopping(_)) {
            let core = Arc::clone(self);
            *phase = Phase::Stopping(runtime::spawn(async move {
                let tasks = std::mem::take(
                    &mut *core
                        .lifecycle
                        .background
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                );
                for task in &tasks {
                    task.abort();
                }
                for task in tasks {
                    let _ = task.await;
                }
                tosu::service::stop_live(&core.tosu).await;
                let cancelled = danser::cancel_all(&core);
                while core.danser.is_busy()
                    || core
                        .beatmap_download
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_some()
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                runtime::spawn_blocking(move || {
                    tosu::cleanup_on_exit(&core.tosu);
                    let driver = tablet_driver::service::stop(&core.otd);
                    core.local_analysis.shutdown();
                    core.collections.wait_for_writes();
                    core.store.wait_for_writes();
                    core.local_database.shutdown();
                    cancelled.and(driver)
                })
                .await
                .map_err(task_error)?
            }));
        }
        let Phase::Stopping(task) = &mut *phase else {
            unreachable!()
        };
        let result = task.await.unwrap_or_else(|error| Err(task_error(error)));
        *phase = Phase::Stopped(result.clone());
        result
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        // 嵌入方忘记显式关闭时仍要唤醒监听线程，Drop 不能阻塞宿主执行器。
        self.directory.close();
        self.local_analysis.request_stop();
        for task in self
            .lifecycle
            .background
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            task.abort();
        }
        drop(self.tosu.abort_live());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{
        local_analysis::{LocalClient, LocalPresenceState},
        local_database::{self, models::DatabasePhase},
    };
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Arc<Core>) {
        let temp = tempfile::tempdir().unwrap();
        let stable = temp.path().join("game");
        fs::create_dir_all(stable.join("Songs")).unwrap();
        let cache = temp.path().join("local-analysis");
        fs::create_dir_all(&cache).unwrap();
        fs::write(
            cache.join("sources.json"),
            serde_json::json!({"stable": stable, "lazer":temp.path().join("offline")}).to_string(),
        )
        .unwrap();
        let core = Arc::new(Core::new(temp.path()).unwrap());
        (temp, core)
    }

    #[tokio::test]
    async fn embedded_host_start_stop_are_idempotent_and_release_resources() {
        let (dir, core) = fixture();
        let analysis = core.local_analysis.clone();
        assert!(!analysis.restored());
        assert!(Arc::ptr_eq(
            &analysis.database().unwrap().unwrap(),
            &core.local_database
        ));
        let (a, b) = tokio::join!(core.start(), core.start());
        a.unwrap();
        b.unwrap();
        assert!(analysis.restored());
        let stable = LocalClient::Stable;
        assert_eq!(
            analysis.beatmap_presence(vec![1], Some(stable)).unwrap()[0].status,
            LocalPresenceState::Unknown
        );
        let summary = analysis.scan(stable, false, Arc::new(|_| {})).unwrap();
        assert_eq!(summary.beatmap_count, 0);
        assert_eq!(
            analysis.beatmap_presence(vec![1], Some(stable)).unwrap()[0].status,
            LocalPresenceState::Missing
        );
        core.start().await.unwrap();
        assert_eq!(
            analysis.summary(stable).unwrap().unwrap().scanned_at,
            summary.scanned_at
        );
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        core.spawn_background(async move {
            let _ = rx.await;
        });
        let (a, b) = tokio::join!(core.shutdown(), core.shutdown());
        a.unwrap();
        b.unwrap();
        assert!(tx.is_closed());
        assert_eq!(core.start().await.unwrap_err().code, "CORE_STOPPING");
        assert!(analysis.scan(stable, false, Arc::new(|_| {})).is_err());
        assert_eq!(
            analysis.reset_source(stable).unwrap_err().code,
            "CORE_STOPPING"
        );
        assert_eq!(
            local_database::retry(&core).unwrap_err().code,
            "CORE_STOPPING"
        );
        assert!(Core::new(dir.path()).is_err());
        let weak = Arc::downgrade(&analysis);
        drop(analysis);
        drop(core);
        assert!(weak.upgrade().is_none(), "后台线程仍持有服务");
        let restored = Arc::new(Core::new(dir.path()).unwrap());
        restored.start().await.unwrap();
        assert_eq!(
            restored
                .local_analysis
                .summary(stable)
                .unwrap()
                .unwrap()
                .scanned_at,
            summary.scanned_at
        );
        restored.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn database_recovery_promotes_json_and_reloads_without_manual_migration() {
        let (dir, core) = fixture();
        core.start().await.unwrap();
        let lib = &core.local_analysis;
        let summary = lib
            .scan(LocalClient::Stable, false, Arc::new(|_| {}))
            .unwrap();
        assert_eq!(lib.library_storage_status().unwrap()[0].storage, "json");
        let db = dir.path().join("db");
        let configured = local_database::initialize(&core, db.to_str().unwrap()).unwrap();
        assert_eq!(configured.phase, DatabasePhase::Ready);
        assert_eq!(lib.library_storage_status().unwrap()[0].storage, "database");
        core.shutdown().await.unwrap();
        drop(core);
        let moved = dir.path().join("moved");
        fs::rename(&db, &moved).unwrap();
        fs::remove_file(dir.path().join("local-analysis/stable-index.json")).unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        core.start().await.unwrap();
        assert!(core.store.settings_snapshot().is_ok());
        assert_eq!(
            core.local_database.status().unwrap().phase,
            DatabasePhase::Error
        );
        assert!(
            core.local_analysis
                .summary(LocalClient::Stable)
                .unwrap()
                .is_none()
        );
        let status = local_database::locate(&core, moved.to_str().unwrap()).unwrap();
        assert_eq!(status.database_uuid, configured.database_uuid);
        assert_eq!(
            core.local_analysis
                .summary(LocalClient::Stable)
                .unwrap()
                .unwrap()
                .scanned_at,
            summary.scanned_at
        );
        assert_eq!(
            local_database::retry(&core).unwrap().phase,
            DatabasePhase::Ready
        );
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn file_change_after_start_rebuilds_index_without_manual_scan() {
        let (dir, core) = fixture();
        core.start().await.unwrap();
        let songs = dir.path().join("game/Songs/set");
        fs::create_dir(&songs).unwrap();
        fs::write(songs.join("demo.osu"),"osu file format v14\n[General]\nAudioFilename:test.mp3\nMode:0\n[Metadata]\nTitle:Test\nArtist:A\nCreator:C\nVersion:Easy\nBeatmapID:4\n[HitObjects]\n128,64,1000,1,0,0:0:0:0:\n").unwrap();
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if core
                    .local_analysis
                    .summary(LocalClient::Stable)
                    .unwrap()
                    .is_some_and(|s| s.beatmap_count == 1)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("应在启动后立即接收文件变化");
        core.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_waits_for_inflight_scan_and_does_not_publish_cancelled_work() {
        let (_dir, core) = fixture();
        core.start().await.unwrap();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let ready = Mutex::new(Some(ready_tx));
        let (release, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        let service = core.local_analysis.clone();
        let scan = runtime::spawn_blocking(move || {
            service.scan(
                LocalClient::Stable,
                true,
                Arc::new(move |_| {
                    if let Some(sender) = ready.lock().unwrap().take() {
                        sender.send(()).unwrap();
                        wait.lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap();
                    }
                }),
            )
        });
        tokio::time::timeout(Duration::from_secs(10), ready_rx)
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), core.shutdown())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        assert!(scan.await.unwrap().is_err());
        core.shutdown().await.unwrap();
        assert!(
            core.local_analysis
                .summary(LocalClient::Stable)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn retained_desktop_services_cannot_write_or_let_another_owner_in() {
        let (dir, core) = fixture();
        let store = core.store.clone();
        let database = core.local_database.clone();
        let collections = core.collections.clone();
        core.shutdown().await.unwrap();
        drop(core);
        assert_eq!(
            store
                .update_settings(|s| s.onboarding_version = 2)
                .unwrap_err()
                .code,
            "CORE_STOPPING"
        );
        assert_eq!(database.retry().unwrap_err().code, "CORE_STOPPING");
        assert_eq!(
            collections.create("late", "tester").unwrap_err().code,
            "CORE_STOPPING"
        );
        assert!(Core::new(dir.path()).is_err());
        drop((store, database, collections));
        assert!(Core::new(dir.path()).is_ok());
    }

    #[tokio::test]
    async fn shutdown_before_start_is_terminal_and_cancels_active_work() {
        let (_dir, core) = fixture();
        let signal = Arc::new(std::sync::atomic::AtomicBool::new(false));
        *core.beatmap_download.lock().unwrap() = Some(signal.clone());
        core.request_shutdown();
        assert!(signal.load(std::sync::atomic::Ordering::Acquire));
        core.beatmap_download.lock().unwrap().take();
        core.shutdown().await.unwrap();
        assert_eq!(core.start().await.unwrap_err().code, "CORE_STOPPING");
    }
}
