//! 在线谱面模块的业务命令层：搜索、收集、详情、背景图、镜像状态、批量下载与取消。

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::Value;

use crate::{
    Core,
    error::{CommandError, CommandResult},
    features::{
        account::ensure_access_token,
        game_session::{self, BeatmapOpenResult},
        local_analysis::LocalClient,
    },
    infrastructure::logging::{finish_span, global},
    runtime,
};

use super::models::{
    BeatmapDownloadProgress, BeatmapDownloadRequest, BeatmapDownloadResult, CollectedBeatmapsets,
    OnlineBeatmapSearchQuery,
};
use super::providers;
use super::tools::{
    MAX_BATCH_ITEMS, MAX_COLLECT_RESULTS, annotate_source, emit_progress, prepare_destination,
    search_with_adapters,
};

/// 搜索始终走 osu! 官方 API；镜像只参与下载，不参与搜索。
/// 输入在本层反序列化；失败统一通过 `CommandResult` 返回可展示的原因。
pub async fn search_online_beatmapsets(
    core: &Core,
    query: OnlineBeatmapSearchQuery,
) -> CommandResult<Value> {
    let span = global().map(|logger| logger.operation("online_beatmaps", "search_beatmapsets"));

    if let Some(ref s) = span {
        s.info(
            "搜索在线谱面",
            Some(serde_json::json!({
                "query": query.query,
                "title": query.title,
                "title_unicode": query.title_unicode,
                "artist": query.artist,
                "status": query.status,
            })),
        );
    }

    let result = search_with_adapters(&query, core).await;
    finish_span(span, result)
}

/// 按官方游标翻页收集去重结果，页间停留 150ms 以降低限流风险。
pub async fn collect_online_beatmapsets(
    core: &Core,
    mut query: OnlineBeatmapSearchQuery,
    limit: usize,
) -> CommandResult<CollectedBeatmapsets> {
    let limit = limit.clamp(1, MAX_COLLECT_RESULTS);
    query.cursor_string = None;
    let mut items = Vec::new();
    // 谱面集 ID 去重；游标去重用于在 API 重复返回同一游标时终止翻页。
    let mut seen_ids = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut available_total = None;

    loop {
        let response = search_with_adapters(&query, core).await?;
        available_total = available_total.or_else(|| response.get("total").and_then(Value::as_u64));
        let page_items = response
            .get("beatmapsets")
            .and_then(Value::as_array)
            .ok_or_else(|| CommandError::new("INVALID_DATA", "osu! 搜索响应缺少 beatmapsets"))?;

        for item in page_items {
            let Some(id) = item.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if seen_ids.insert(id) {
                items.push(item.clone());
            }
            if items.len() >= limit {
                break;
            }
        }
        if items.len() >= limit {
            break;
        }

        let Some(cursor) = response
            .get("cursor_string")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|cursor| !cursor.is_empty())
        else {
            break;
        };
        if !seen_cursors.insert(cursor.clone()) {
            break;
        }
        query.cursor_string = Some(cursor);
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let truncated = available_total.is_some_and(|total| items.len() < total as usize);
    Ok(CollectedBeatmapsets {
        items,
        available_total,
        truncated,
    })
}

/// 读取官方谱面集详情（需登录令牌）。
pub async fn get_online_beatmapset(core: &Core, beatmapset_id: u64) -> CommandResult<Value> {
    let access_token = ensure_access_token(core).await?;
    let mut value = core
        .api
        .get_beatmapset(&access_token, beatmapset_id)
        .await?;
    annotate_source(&mut value, "official");
    Ok(value)
}

/// 读取当前谱面集的原始背景。结果会持久缓存，只为舞台上已稳定选中的谱面请求远端。
pub async fn get_online_beatmap_background(
    core: &Core,
    beatmapset_id: u64,
) -> CommandResult<Option<String>> {
    core.online_artwork.load_or_fetch(beatmapset_id).await
}

/// 难度（beatmap）级元数据来自 Nerinyan 镜像。
pub async fn get_online_beatmap(core: &Core, beatmap_id: u64) -> CommandResult<Value> {
    let mut value = core.providers.nerinyan_beatmap(beatmap_id).await?;
    annotate_source(&mut value, "nerinyan");
    Ok(value)
}

/// 返回各镜像的健康状态与能力矩阵，供下载源选择器展示。
pub async fn get_online_beatmap_provider_status(
    core: &Core,
) -> CommandResult<Vec<providers::ProviderStatus>> {
    Ok(core.providers.statuses().await)
}

/// 批量下载入口：先去重，再由 `batch::run` 以受限并发执行，
/// 全程经 `beatmap-download-progress` 事件汇报进度；同一时刻仅允许一个批量任务。
/// `client` 指定导入目标：缺省只保存曲包；指定后默认导入该客户端，
/// `open_after_download=false` 保留只下载，绝不回退到另一端。
pub async fn download_online_beatmapsets(
    core: &Arc<Core>,
    request: BeatmapDownloadRequest,
) -> CommandResult<BeatmapDownloadResult> {
    let mut span = global().map(|logger| logger.operation("online_beatmaps", "download_batch"));

    if let Some(ref s) = span {
        s.info(
            format!("开始批量下载 {} 个谱面", request.items.len()),
            Some(serde_json::json!({
                "count": request.items.len(),
                "provider": request.provider,
                "include_video": request.include_video,
                "overwrite": request.overwrite,
                "client": request.client.map(|client| client.to_string()),
            })),
        );
    }

    if request.items.is_empty() {
        let error = CommandError::new("EMPTY_DOWNLOAD_QUEUE", "下载队列为空");
        if let Some(ref mut s) = span {
            s.finish_error(&error);
        }
        return Err(error);
    }
    if request.items.len() > MAX_BATCH_ITEMS {
        let error = CommandError::new(
            "DOWNLOAD_LIMIT_EXCEEDED",
            format!("单次最多下载 {MAX_BATCH_ITEMS} 个谱面集"),
        );
        if let Some(ref mut s) = span {
            s.finish_error(&error);
        }
        return Err(error);
    }

    let destination = prepare_destination(&request.destination)?;
    // 同一谱面集只保留第一条，避免重复下载与重复计数。
    let mut unique_ids = HashSet::new();
    let items = request
        .items
        .iter()
        .filter(|item| unique_ids.insert(item.beatmapset_id))
        .cloned()
        .collect::<Vec<_>>();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        // 注册取消句柄并做单例互斥：已有批量任务在运行时直接拒绝。
        let mut slot = core
            .beatmap_download
            .lock()
            .map_err(|_| CommandError::new("STATE_ERROR", "下载队列状态锁已损坏"))?;
        core.ensure_active()?;
        if slot.is_some() {
            return Err(CommandError::new(
                "DOWNLOAD_ALREADY_RUNNING",
                "已有一个批量下载任务正在运行",
            ));
        }
        *slot = Some(cancel.clone());
    }
    // RAII：即使本 future 在任意 await 点被宿主丢弃，也保证释放下载槽。
    let _download_slot = DownloadSlotGuard {
        core: Arc::clone(core),
        cancel: Arc::clone(&cancel),
    };

    let total = items.len();
    emit_progress(BeatmapDownloadProgress {
        phase: "started".into(),
        total,
        processed: 0,
        completed: 0,
        skipped: 0,
        failed: 0,
        current_beatmapset_id: None,
        current_title: None,
        message: Some(format!("准备下载 {total} 个谱面集")),
        downloaded_bytes: 0,
        total_bytes: None,
        bytes_per_second: 0.0,
        completed_paths: None,
        destination: None,
    });

    let progress = |event| emit_progress(event);
    let telemetry = super::batch::BatchTelemetry {
        progress: &progress,
        received: &AtomicU64::new(0),
        on_cooldown: &|_| {},
    };
    let result = super::batch::run(core, &items, &request, &destination, &cancel, &telemetry).await;
    let completed = result.completed;
    let skipped = result.skipped;
    let cancelled = result.cancelled;
    emit_progress(BeatmapDownloadProgress {
        phase: if cancelled { "cancelled" } else { "finished" }.into(),
        total,
        processed: completed + skipped + result.failed,
        completed,
        skipped,
        failed: result.failed,
        current_beatmapset_id: None,
        current_title: None,
        message: Some(if cancelled {
            "下载任务已取消".into()
        } else {
            format!(
                "下载完成：成功 {}，跳过 {}，失败 {}",
                completed, skipped, result.failed
            )
        }),
        downloaded_bytes: 0,
        total_bytes: None,
        bytes_per_second: 0.0,
        completed_paths: Some(result.completed_paths.clone()),
        destination: Some(result.destination.clone()),
    });

    // 目标选择：`client` 缺省只保存；指定目标时默认导入；
    // 取消或没有可导入曲包时不触碰任何客户端。
    if let Some(client) = import_target(&request) {
        import_completed_archives(
            core,
            client,
            result.completed_paths.clone(),
            Arc::clone(&cancel),
        )
        .await;
    }

    if let Some(ref mut s) = span {
        s.finish_ok(Some(serde_json::json!({
            "total": result.total,
            "completed": result.completed,
            "skipped": result.skipped,
            "failed": result.failed,
            "cancelled": result.cancelled,
        })));
    }

    Ok(result)
}

/// 目标选择：`client` 缺省只保存曲包；显式目标默认导入，`open_after_download`
/// 显式为 `false` 时保留只下载。
fn import_target(request: &BeatmapDownloadRequest) -> Option<LocalClient> {
    request
        .client
        .filter(|_| request.open_after_download != Some(false))
}

/// 下载槽守卫：本 future 在任意 await 点被宿主丢弃时仍会释放取消槽，
/// 避免残留句柄永久拒绝后续批量任务。
struct DownloadSlotGuard {
    core: Arc<Core>,
    cancel: Arc<AtomicBool>,
}

impl Drop for DownloadSlotGuard {
    fn drop(&mut self) {
        // 仅当槽内仍是本次任务的句柄时才清空，避免误清后续任务。
        if let Ok(mut slot) = self.core.beatmap_download.lock()
            && slot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.cancel))
        {
            *slot = None;
        }
    }
}

/// 下载完成后的导入收尾：取消或没有可导入曲包时不导入；
/// `open_beatmap_files` 是阻塞操作，经 `runtime::spawn_blocking` 执行；
/// 导入结果或失败以独立事件与日志单独汇报，不并入下载汇总，也不吞错误。
async fn import_completed_archives(
    core: &Arc<Core>,
    client: LocalClient,
    archive_paths: Vec<String>,
    cancel: Arc<AtomicBool>,
) -> Option<CommandResult<BeatmapOpenResult>> {
    if cancel.load(Ordering::Relaxed) || archive_paths.is_empty() {
        return None;
    }
    let core = Arc::clone(core);
    let import_cancel = Arc::clone(&cancel);
    let imported = runtime::spawn_blocking(move || {
        game_session::open_beatmap_files(client, &archive_paths, &import_cancel, &core)
    })
    .await;
    let outcome = imported.unwrap_or_else(|join_error| {
        Err(CommandError::new(
            "IMPORT_TASK_FAILED",
            format!("导入任务异常结束：{join_error}"),
        ))
    });
    let (phase, message) = match &outcome {
        Ok(opened) if opened.failed == 0 => (
            "import_finished",
            format!("已导入 {} 个曲包", opened.opened),
        ),
        Ok(opened) => (
            "import_finished",
            format!(
                "导入完成，{} 个曲包失败：{}",
                opened.failed,
                opened.failures.join("；")
            ),
        ),
        Err(error) => ("import_failed", format!("导入失败：{}", error.message)),
    };
    let span =
        global().map(|logger| logger.operation("online_beatmaps", "import_downloaded_archives"));
    let outcome = finish_span(span, outcome);
    emit_progress(BeatmapDownloadProgress {
        phase: phase.into(),
        message: Some(message),
        ..Default::default()
    });
    Some(outcome)
}

/// 仅置位取消标志；实际停止是协作式的，由下载循环在检查点感知并退出。
pub fn cancel_online_beatmap_download(core: &Core) -> CommandResult<()> {
    let slot = core
        .beatmap_download
        .lock()
        .map_err(|_| CommandError::new("STATE_ERROR", "下载队列状态锁已损坏"))?;
    let Some(cancel) = slot.as_ref() else {
        return Err(CommandError::new(
            "DOWNLOAD_NOT_RUNNING",
            "当前没有批量下载任务",
        ));
    };
    cancel.store(true, Ordering::Relaxed);
    Ok(())
}

// 不依赖网络的入口校验、目标选择、取消槽互斥与导入收尾的单元测试。
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use tempfile::tempdir;

    use crate::Core;

    use super::super::models::{BeatmapDownloadItem, BeatmapDownloadRequest};
    use super::*;

    fn sample_item(beatmapset_id: u64) -> BeatmapDownloadItem {
        BeatmapDownloadItem {
            beatmapset_id,
            artist: "artist".into(),
            title: "title".into(),
            expected_beatmap_ids: Vec::new(),
            allow_extra_difficulties: false,
        }
    }

    fn sample_request(destination: &str) -> BeatmapDownloadRequest {
        BeatmapDownloadRequest {
            destination: destination.into(),
            items: vec![sample_item(1)],
            provider: "sayobot".into(),
            overwrite: false,
            include_video: true,
            client: None,
            open_after_download: None,
        }
    }

    /// 配置好 stable 来源（含 Songs）的核心服务，供导入收尾测试使用。
    fn core_with_stable(data: &std::path::Path, source: &std::path::Path) -> Arc<Core> {
        std::fs::create_dir_all(source.join("Songs")).expect("创建 Songs");
        let core = Arc::new(Core::new(data).expect("装配核心"));
        core.local_analysis
            .set_source(LocalClient::Stable, source)
            .expect("配置 stable 来源");
        core
    }

    /// 构造一个只含一张 .osu 谱面的有效 .osz，返回其路径字符串。
    fn write_osz(directory: &std::path::Path, set_id: u64) -> String {
        let path = directory.join(format!("{set_id} Sample.osz"));
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).expect("创建曲包文件"));
        archive
            .start_file("chart.osu", zip::write::SimpleFileOptions::default())
            .expect("写入谱面条目");
        std::io::Write::write_all(
            &mut archive,
            format!(
                "osu file format v14\n[Metadata]\nTitle:Sample\nBeatmapID:{set_id}01\nBeatmapSetID:{set_id}\n"
            )
            .as_bytes(),
        )
        .expect("写入谱面内容");
        archive.finish().expect("完成曲包");
        path.to_string_lossy().into_owned()
    }

    fn songs_entries(source: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(source.join("Songs"))
            .expect("Songs 目录")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn cancel_without_running_batch_reports_not_running() {
        let dir = tempdir().expect("创建临时目录");
        let core = Core::new(dir.path()).expect("装配核心");
        let error = cancel_online_beatmap_download(&core).expect_err("无任务时应报错");
        assert_eq!(error.code, "DOWNLOAD_NOT_RUNNING");
    }

    #[tokio::test]
    async fn empty_queue_is_rejected_without_touching_the_download_slot() {
        let dir = tempdir().expect("创建临时目录");
        let core = Arc::new(Core::new(dir.path()).expect("装配核心"));
        let mut request = sample_request(dir.path().to_string_lossy().as_ref());
        request.items.clear();
        let error = download_online_beatmapsets(&core, request)
            .await
            .expect_err("空队列应被拒绝");
        assert_eq!(error.code, "EMPTY_DOWNLOAD_QUEUE");
        assert!(core.beatmap_download.lock().expect("取消槽").is_none());
    }

    #[tokio::test]
    async fn oversized_batch_is_rejected_without_touching_the_download_slot() {
        let dir = tempdir().expect("创建临时目录");
        let core = Arc::new(Core::new(dir.path()).expect("装配核心"));
        let mut request = sample_request(dir.path().to_string_lossy().as_ref());
        request.items = (0..=MAX_BATCH_ITEMS)
            .map(|id| sample_item(id as u64))
            .collect::<Vec<_>>();
        let error = download_online_beatmapsets(&core, request)
            .await
            .expect_err("超限批量应被拒绝");
        assert_eq!(error.code, "DOWNLOAD_LIMIT_EXCEEDED");
        assert!(core.beatmap_download.lock().expect("取消槽").is_none());
    }

    #[tokio::test]
    async fn running_batch_slot_rejects_a_second_batch_and_stays_untouched() {
        let dir = tempdir().expect("创建临时目录");
        let core = Arc::new(Core::new(dir.path()).expect("装配核心"));
        let destination = dir.path().join("downloads");
        *core.beatmap_download.lock().expect("取消槽") = Some(Arc::new(AtomicBool::new(false)));
        let request = sample_request(destination.to_string_lossy().as_ref());
        let error = download_online_beatmapsets(&core, request)
            .await
            .expect_err("已有任务时应拒绝新批量");
        assert_eq!(error.code, "DOWNLOAD_ALREADY_RUNNING");
        assert!(core.beatmap_download.lock().expect("取消槽").is_some());
    }

    #[test]
    fn target_selection_follows_client_and_open_after_download() {
        let mut request = sample_request("unused");
        assert_eq!(import_target(&request), None);

        request.client = Some(LocalClient::Stable);
        assert_eq!(import_target(&request), Some(LocalClient::Stable));

        request.client = Some(LocalClient::Lazer);
        request.open_after_download = Some(true);
        assert_eq!(import_target(&request), Some(LocalClient::Lazer));

        request.open_after_download = Some(false);
        assert_eq!(import_target(&request), None);
    }

    #[tokio::test]
    async fn explicit_client_imports_into_the_requested_target() {
        let data = tempdir().expect("创建临时目录");
        let source = tempdir().expect("创建临时目录");
        let core = core_with_stable(data.path(), source.path());
        let archive = write_osz(data.path(), 880001);
        let outcome = import_completed_archives(
            &core,
            LocalClient::Stable,
            vec![archive],
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .expect("有曲包时应尝试导入");
        let opened = outcome.expect("有效曲包应导入成功");
        assert_eq!(opened.opened, 1);
        assert_eq!(opened.failed, 0);
        assert!(!songs_entries(source.path()).is_empty());
    }

    #[tokio::test]
    async fn cancelled_or_empty_result_never_imports() {
        let data = tempdir().expect("创建临时目录");
        let source = tempdir().expect("创建临时目录");
        let core = core_with_stable(data.path(), source.path());
        let archive = write_osz(data.path(), 880002);

        let cancelled = import_completed_archives(
            &core,
            LocalClient::Stable,
            vec![archive],
            Arc::new(AtomicBool::new(true)),
        )
        .await;
        assert!(cancelled.is_none());
        assert!(songs_entries(source.path()).is_empty());

        let empty = import_completed_archives(
            &core,
            LocalClient::Stable,
            Vec::new(),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        assert!(empty.is_none());
        assert!(songs_entries(source.path()).is_empty());
    }

    #[tokio::test]
    async fn import_failure_is_reported_instead_of_swallowed() {
        let data = tempdir().expect("创建临时目录");
        let source = tempdir().expect("创建临时目录");
        let core = core_with_stable(data.path(), source.path());
        let missing = data
            .path()
            .join("990000 Missing.osz")
            .to_string_lossy()
            .into_owned();
        let outcome = import_completed_archives(
            &core,
            LocalClient::Stable,
            vec![missing],
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .expect("有路径时应尝试导入");
        let opened = outcome.expect("stable 导入按逐包失败汇报，不吞错");
        assert_eq!(opened.opened, 0);
        assert_eq!(opened.failed, 1);
        assert!(songs_entries(source.path()).is_empty());
    }

    #[test]
    fn download_slot_guard_releases_the_slot_when_dropped() {
        let dir = tempdir().expect("创建临时目录");
        let core = Arc::new(Core::new(dir.path()).expect("装配核心"));
        let cancel = Arc::new(AtomicBool::new(false));
        *core.beatmap_download.lock().expect("取消槽") = Some(Arc::clone(&cancel));
        drop(DownloadSlotGuard {
            core: Arc::clone(&core),
            cancel,
        });
        assert!(core.beatmap_download.lock().expect("取消槽").is_none());
    }

    #[test]
    fn download_slot_guard_keeps_a_replaced_handle_intact() {
        let dir = tempdir().expect("创建临时目录");
        let core = Arc::new(Core::new(dir.path()).expect("装配核心"));
        let stale = Arc::new(AtomicBool::new(false));
        *core.beatmap_download.lock().expect("取消槽") = Some(Arc::clone(&stale));
        let guard = DownloadSlotGuard {
            core: Arc::clone(&core),
            cancel: stale,
        };
        let next = Arc::new(AtomicBool::new(false));
        *core.beatmap_download.lock().expect("取消槽") = Some(Arc::clone(&next));
        drop(guard);
        let slot = core.beatmap_download.lock().expect("取消槽");
        assert!(
            slot.as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &next))
        );
    }
}
