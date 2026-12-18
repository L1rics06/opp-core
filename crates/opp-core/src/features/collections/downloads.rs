//! 缺失谱面补齐：核对收藏条目的本地存在性、反查仅有旧 MD5 的条目、
//! 从下载的 .osz 曲包提取精确 MD5 回填条目，并把曲包解压进导出目录的 Songs。
//!
//! 谱面安装本身复用 `beatmap_import` 的独立入口，这里不再持有下载队列的
//! 安装状态，也不删除任何用户提供的曲包文件。

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::{BufReader, Read},
    path::Path,
};

use futures_util::{StreamExt, stream};

use super::{
    CollectionDownloadItem, CollectionEntry,
    models::CollectionTaskProgress,
    service::{LocalPresenceCacheEntry, cached_local_presence, touch},
    task::ensure_collection_task_active,
};
use crate::{
    Core,
    domain::Ruleset,
    error::{CommandError, CommandResult},
    features::{
        account::ensure_access_token,
        beatmap_import::{
            DownloadedBeatmap, MAX_ARCHIVE_COMPRESSED_BYTES, MAX_ARCHIVE_FILES,
            MAX_INSTALL_EXPANDED_BYTES, MAX_OSU_FILE_BYTES, parse_archive_beatmap,
        },
        local_analysis::LocalClient,
    },
    tools::archive_guard::is_suspicious_compression_ratio,
};

/// 向前端广播 `collection-task-progress` 事件；发射失败静默忽略（进度可丢）。
pub(super) fn emit_collection_progress(
    phase: &str,
    processed: usize,
    total: usize,
    message: impl Into<String>,
) {
    crate::emit(
        "collection-task-progress",
        &CollectionTaskProgress {
            phase: phase.into(),
            processed,
            total,
            message: message.into(),
        },
    );
}

/// 判定收藏条目是否匹配指定的导入模式范围。
///
/// - `rulesets` 为 `None`、空或已包含全部 4 种模式时视为不限模式；
/// - 条目本身缺少 `ruleset` 元数据（如旧 `collection.db` 中尚未反查的条目）默认保留，
///   避免老数据在按模式补齐时被静默丢弃。
pub(super) fn entry_matches_rulesets(
    entry_ruleset: Option<&str>,
    rulesets: Option<&[Ruleset]>,
) -> bool {
    let Some(selected) = rulesets else {
        return true;
    };
    if selected.is_empty() || selected.len() >= 4 {
        return true;
    }
    let Some(raw) = entry_ruleset
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return true;
    };
    let normalized = if raw.eq_ignore_ascii_case("catch") {
        "fruits"
    } else {
        raw
    };
    selected
        .iter()
        .any(|ruleset| normalized.eq_ignore_ascii_case(&ruleset.to_string()))
}

/// 计算所选收藏夹的缺失谱面清单。
/// 依次执行本地存在性核对（绑定扫描时间的缓存）与旧 MD5 的 osu! API 反查（需登录）。
/// 取消走 `Core` 的收藏任务标志（宿主先调用 `begin_collection_task` 重置）。
pub async fn collection_download_items(
    core: &Core,
    folder_ids: Vec<String>,
    rulesets: Option<&[Ruleset]>,
) -> CommandResult<Vec<CollectionDownloadItem>> {
    ensure_collection_task_active(core)?;
    let selected = folder_ids.into_iter().collect::<HashSet<_>>();
    let resolution_candidates = {
        let file = core
            .collections
            .value
            .lock()
            .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?;
        file.folders
            .iter()
            .filter(|folder| selected.contains(&folder.id))
            .flat_map(|folder| {
                folder.entries.iter().filter_map(|entry| {
                    entry.checksum.clone().map(|checksum| {
                        (
                            folder.id.clone(),
                            entry.id.clone(),
                            checksum.to_ascii_lowercase(),
                            entry.resolved,
                        )
                    })
                })
            })
            .collect::<Vec<_>>()
    };
    let stable_scan_at = core
        .local_analysis
        .summary(LocalClient::Stable)?
        .map(|summary| summary.scanned_at);
    let presence_cache = core
        .collections
        .value
        .lock()
        .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?
        .local_presence_cache
        .clone();
    // 缓存仅当记录的扫描时间与最近一次 stable 扫描一致时命中，否则重新核对。
    let cached_resolution = resolution_candidates
        .iter()
        .filter_map(|(_, _, checksum, _)| {
            cached_local_presence(&presence_cache, checksum, &stable_scan_at)
                .map(|present| (checksum.clone(), present))
        })
        .collect::<HashMap<_, _>>();
    let checksums_to_scan = resolution_candidates
        .iter()
        .map(|(_, _, checksum, _)| checksum.clone())
        .filter(|checksum| !cached_resolution.contains_key(checksum))
        .collect::<BTreeSet<_>>();
    let mut scanned_resolution = HashMap::new();
    if stable_scan_at.is_some() && !checksums_to_scan.is_empty() {
        emit_collection_progress(
            "checking",
            cached_resolution.len(),
            cached_resolution.len() + checksums_to_scan.len(),
            format!(
                "已命中 {} 条缓存，正在核对 {} 个本地谱面 MD5",
                cached_resolution.len(),
                checksums_to_scan.len()
            ),
        );
        ensure_collection_task_active(core)?;
        let found = core
            .local_analysis
            .find_beatmaps_by_md5(LocalClient::Stable, &checksums_to_scan)
            .unwrap_or_default();
        scanned_resolution.extend(
            checksums_to_scan
                .iter()
                .map(|checksum| (checksum.clone(), found.contains_key(checksum))),
        );
    } else if !cached_resolution.is_empty() {
        emit_collection_progress(
            "checking",
            cached_resolution.len(),
            cached_resolution.len(),
            format!("已从缓存确认 {} 个谱面 MD5", cached_resolution.len()),
        );
    }
    if !cached_resolution.is_empty() || !scanned_resolution.is_empty() {
        core.collections.update(|file| {
            for (checksum, present) in &scanned_resolution {
                file.local_presence_cache.insert(
                    checksum.clone(),
                    LocalPresenceCacheEntry {
                        present: *present,
                        scan_at: stable_scan_at.clone(),
                    },
                );
            }
            for folder in &mut file.folders {
                if !selected.contains(&folder.id) {
                    continue;
                }
                for entry in &mut folder.entries {
                    let Some(checksum) = entry.checksum.as_deref() else {
                        continue;
                    };
                    if let Some(resolved) = cached_resolution
                        .get(checksum)
                        .or_else(|| scanned_resolution.get(checksum))
                    {
                        entry.resolved = *resolved;
                    }
                }
            }
            Ok(())
        })?;
    }

    missing_collection_download_items(core, &selected, rulesets, |entry| entry.resolved).await
}

/// Completes map IDs and builds download items using the destination's presence check.
pub(super) async fn missing_collection_download_items(
    core: &Core,
    selected: &HashSet<String>,
    rulesets: Option<&[Ruleset]>,
    is_present: impl Fn(&CollectionEntry) -> bool + Sync,
) -> CommandResult<Vec<CollectionDownloadItem>> {
    ensure_collection_task_active(core)?;
    let unresolved_checksums = {
        let file = core
            .collections
            .value
            .lock()
            .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?;
        file.folders
            .iter()
            .filter(|folder| selected.contains(&folder.id))
            .flat_map(|folder| folder.entries.iter())
            .filter(|entry| {
                !is_present(entry)
                    && entry.beatmapset_id.is_none()
                    && entry_matches_rulesets(entry.ruleset.as_deref(), rulesets)
            })
            .filter_map(|entry| entry.checksum.as_deref().map(str::to_ascii_lowercase))
            .collect::<HashSet<_>>()
    };

    let mut unresolvable_lookup_count = 0usize;
    if !unresolved_checksums.is_empty() {
        emit_collection_progress(
            "checking",
            0,
            unresolved_checksums.len(),
            format!("正在查询 {} 个旧 MD5", unresolved_checksums.len()),
        );
        let access_token = ensure_access_token(core).await.map_err(|_| {
            CommandError::new(
                "COLLECTION_LOOKUP_AUTH_REQUIRED",
                format!(
                    "有 {} 个缺失谱面只有旧 MD5。请先登录 osu! 账号，以便查询对应谱面后自动下载",
                    unresolved_checksums.len()
                ),
            )
        })?;
        let mut resolved = HashMap::<String, serde_json::Value>::new();
        // 4 路并发反查；每项处理前检查任务开关，用户取消后立即中止。
        let lookups = stream::iter(unresolved_checksums.iter().cloned())
            .map(|checksum| {
                let access_token = &access_token;
                async move {
                    ensure_collection_task_active(core)?;
                    let value = core
                        .api
                        .lookup_beatmap_by_checksum(access_token, &checksum)
                        .await
                        .ok()
                        .filter(|value| {
                            value
                                .get("id")
                                .and_then(serde_json::Value::as_i64)
                                .is_some()
                                && value
                                    .get("beatmapset_id")
                                    .and_then(serde_json::Value::as_i64)
                                    .is_some()
                        });
                    Ok::<_, CommandError>((checksum, value))
                }
            })
            .buffer_unordered(4);
        futures_util::pin_mut!(lookups);
        let mut processed = 0usize;
        while let Some(result) = lookups.next().await {
            let (checksum, value) = result?;
            if let Some(value) = value {
                resolved.insert(checksum, value);
            }
            processed += 1;
            emit_collection_progress(
                "checking",
                processed,
                unresolved_checksums.len(),
                format!(
                    "正在解析旧收藏条目 {}/{}",
                    processed,
                    unresolved_checksums.len()
                ),
            );
        }
        unresolvable_lookup_count = unresolved_checksums.len().saturating_sub(resolved.len());
        if !resolved.is_empty() {
            core.collections.update(|file| {
                for folder in file
                    .folders
                    .iter_mut()
                    .filter(|folder| selected.contains(&folder.id))
                {
                    for entry in &mut folder.entries {
                        let Some(value) = entry
                            .checksum
                            .as_deref()
                            .and_then(|checksum| resolved.get(&checksum.to_ascii_lowercase()))
                        else {
                            continue;
                        };
                        entry.beatmap_id = value
                            .get("id")
                            .and_then(serde_json::Value::as_i64)
                            .and_then(|id| i32::try_from(id).ok());
                        entry.beatmapset_id = value
                            .get("beatmapset_id")
                            .and_then(serde_json::Value::as_i64)
                            .and_then(|id| i32::try_from(id).ok());
                        if let Some(version) =
                            value.get("version").and_then(serde_json::Value::as_str)
                        {
                            entry.difficulty_name = version.to_string();
                        }
                        if let Some(mode) = value.get("mode").and_then(serde_json::Value::as_str) {
                            entry.ruleset = Some(mode.to_string());
                        }
                        if let Some(set) = value.get("beatmapset") {
                            if let Some(title) = set
                                .get("title_unicode")
                                .or_else(|| set.get("title"))
                                .and_then(serde_json::Value::as_str)
                            {
                                entry.title = title.to_string();
                            }
                            if let Some(artist) = set
                                .get("artist_unicode")
                                .or_else(|| set.get("artist"))
                                .and_then(serde_json::Value::as_str)
                            {
                                entry.artist = artist.to_string();
                            }
                            if let Some(creator) =
                                set.get("creator").and_then(serde_json::Value::as_str)
                            {
                                entry.creator = creator.to_string();
                            }
                        }
                    }
                }
                Ok(())
            })?;
        }
    }

    let file = core
        .collections
        .value
        .lock()
        .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?;
    // 汇总仍未解析但已知 beatmapset 的条目，按谱面集去重得到待下载清单。
    let mut seen = HashSet::new();
    let items = file
        .folders
        .iter()
        .filter(|folder| selected.contains(&folder.id))
        .flat_map(|folder| folder.entries.iter())
        .filter(|entry| {
            !is_present(entry) && entry_matches_rulesets(entry.ruleset.as_deref(), rulesets)
        })
        .filter_map(|entry| {
            entry
                .beatmapset_id
                .filter(|id| seen.insert(*id))
                .map(|beatmapset_id| CollectionDownloadItem {
                    beatmapset_id,
                    artist: entry.artist.clone(),
                    title: entry.title.clone(),
                })
        })
        .collect::<Vec<_>>();
    if items.is_empty() && unresolvable_lookup_count > 0 {
        return Err(CommandError::new(
            "COLLECTION_LOOKUP_FAILED",
            format!(
                "{unresolvable_lookup_count} 个缺失谱面只有旧 MD5，osu! 官网未能找到对应谱面，当前无法自动下载"
            ),
        ));
    }
    Ok(items)
}

#[derive(Default)]
pub(super) struct ExtractedArchiveBatch {
    pub(super) downloaded: HashMap<i32, DownloadedBeatmap>,
    pub(super) legacy_maps: Vec<DownloadedBeatmap>,
    pub(super) extracted_sets: usize,
    pub(super) extracted_checksums: BTreeSet<String>,
    pub(super) failures: Vec<String>,
}

impl ExtractedArchiveBatch {
    pub(super) fn append(&mut self, batch: Self) {
        self.downloaded.extend(batch.downloaded);
        self.legacy_maps.extend(batch.legacy_maps);
        self.extracted_sets += batch.extracted_sets;
        self.extracted_checksums.extend(batch.extracted_checksums);
        self.failures.extend(batch.failures);
    }
}

/// Validate each archive independently, then materialize it in its own Songs directory.
pub(super) fn extract_archives_for_bundle(
    songs_root: &Path,
    archive_paths: &[String],
) -> CommandResult<ExtractedArchiveBatch> {
    fs::create_dir_all(songs_root)?;
    let mut batch = ExtractedArchiveBatch::default();
    for path in archive_paths {
        let maps = match extract_bundle_archive(songs_root, Path::new(path)) {
            Ok(maps) => maps,
            Err(error) => {
                batch.failures.push(format!("{path}：{}", error.message));
                continue;
            }
        };
        batch.extracted_sets += 1;
        for (beatmap_id, map) in maps {
            batch.extracted_checksums.insert(map.checksum.clone());
            match beatmap_id {
                Some(id) => {
                    batch.downloaded.insert(id, map);
                }
                None => batch.legacy_maps.push(map),
            }
        }
    }
    Ok(batch)
}

fn extract_bundle_archive(
    songs_root: &Path,
    path: &Path,
) -> CommandResult<Vec<(Option<i32>, DownloadedBeatmap)>> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("osz"))
        || fs::metadata(path)?.len() > MAX_ARCHIVE_COMPRESSED_BYTES
    {
        return Err(CommandError::new(
            "INVALID_ARCHIVE",
            "曲包格式或压缩体积不符合要求",
        ));
    }
    let mut archive = zip::ZipArchive::new(BufReader::new(fs::File::open(path)?))
        .map_err(|error| CommandError::new("INVALID_ARCHIVE", error.to_string()))?;
    if archive.len() > MAX_ARCHIVE_FILES
        || archive
            .decompressed_size()
            .is_none_or(|size| size > u128::from(MAX_INSTALL_EXPANDED_BYTES))
    {
        return Err(CommandError::new(
            "INVALID_ARCHIVE",
            "曲包的文件数或展开体积超出限制",
        ));
    }
    let destination = tempfile::Builder::new()
        .prefix("opp-set-")
        .tempdir_in(songs_root)?;
    let mut maps = Vec::new();
    let mut expanded = 0u64;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|error| CommandError::new("INVALID_ARCHIVE", error.to_string()))?;
        if is_suspicious_compression_ratio(file.size(), file.compressed_size()) {
            return Err(CommandError::new(
                "INVALID_ARCHIVE",
                "曲包包含压缩比异常的文件",
            ));
        }
        let relative = file
            .enclosed_name()
            .ok_or_else(|| CommandError::new("INVALID_ARCHIVE", "曲包包含无效的文件路径"))?;
        if !relative.components().all(|component| {
            matches!(component, std::path::Component::Normal(name) if !name.to_string_lossy().contains([':', '\\']))
        }) {
            return Err(CommandError::new("INVALID_ARCHIVE", "曲包包含无效的文件路径"));
        }
        let target = destination.path().join(relative);
        if file.is_dir() {
            fs::create_dir_all(target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let is_map = target
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("osu"));
        let remaining = MAX_INSTALL_EXPANDED_BYTES - expanded;
        let max_bytes = if is_map {
            remaining.min(MAX_OSU_FILE_BYTES)
        } else {
            remaining
        };
        if file.size() > max_bytes {
            return Err(CommandError::new("INVALID_ARCHIVE", "曲包展开体积超出限制"));
        }
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let written = std::io::copy(&mut file.by_ref().take(max_bytes + 1), &mut output)?;
        if written > max_bytes || written != file.size() {
            return Err(CommandError::new(
                "INVALID_ARCHIVE",
                "曲包文件体积与记录不符",
            ));
        }
        expanded += written;
        if is_map {
            drop(output);
            maps.push(parse_archive_beatmap(&fs::read(target)?));
        }
    }
    if maps.is_empty() {
        return Err(CommandError::new(
            "INVALID_ARCHIVE",
            "曲包中没有 .osu 谱面文件",
        ));
    }
    let _ = destination.keep();
    Ok(maps)
}

/// 将已解析曲包中的精确 MD5 与元数据回填到所选收藏夹条目。
///
/// `mark_resolved` 为 `true` 表示曲包已解压进 Stable `Songs/`（标记本地已解析）；
/// 为 `false` 表示仅解压进了 lazer 导出目录（补齐 `checksum` 以便写入 `collection.db`，
/// 但不把 Stable 本地状态误标为已安装）。
pub(super) fn apply_downloaded_maps(
    file: &mut super::service::CollectionFile,
    selected: &HashSet<String>,
    downloaded: &HashMap<i32, DownloadedBeatmap>,
    legacy_maps: &[DownloadedBeatmap],
    mark_resolved: bool,
) -> (usize, usize) {
    // 谱面集级回退索引：每个集合取最小 BeatmapID 的难度作为代表，
    // 供没有难度 ID 的占位条目（备份恢复、曲包未解析集合）回填。
    let mut downloaded_by_set = HashMap::<i32, (i32, DownloadedBeatmap)>::new();
    for (&beatmap_id, map) in downloaded {
        let Some(set_id) = map.beatmapset_id else {
            continue;
        };
        match downloaded_by_set.get_mut(&set_id) {
            Some(current) if current.0 <= beatmap_id => {}
            current_slot => {
                let value = (beatmap_id, map.clone());
                match current_slot {
                    Some(current) => *current = value,
                    None => {
                        downloaded_by_set.insert(set_id, value);
                    }
                }
            }
        }
    }
    // 老格式（无 ID）.osu 的标题回退索引：先按（标题, 难度名）精确命中，
    // 再退回同标题首个难度，供经典老图的条目回填 MD5。
    let mut legacy_by_difficulty = HashMap::<(String, String), &DownloadedBeatmap>::new();
    let mut legacy_by_title = HashMap::<String, &DownloadedBeatmap>::new();
    for map in legacy_maps {
        let title = map.title.to_lowercase();
        legacy_by_title.entry(title.clone()).or_insert(map);
        if !map.difficulty_name.is_empty() {
            legacy_by_difficulty
                .entry((title, map.difficulty_name.to_lowercase()))
                .or_insert(map);
        }
    }

    let mut resolved_entries = 0usize;
    let mut unresolved_entries = 0usize;
    for folder in &mut file.folders {
        if !selected.contains(&folder.id) {
            continue;
        }
        let mut changed = false;
        for entry in &mut folder.entries {
            if mark_resolved && entry.resolved {
                continue;
            }
            if !mark_resolved
                && entry
                    .checksum
                    .as_deref()
                    .is_some_and(|checksum| !checksum.is_empty())
            {
                continue;
            }
            // 优先按难度 ID 精确命中；占位条目没有难度 ID，退回按
            // 谱面集代表难度回填；老格式曲包再按（标题, 难度名）/标题命中。
            let representative = entry
                .beatmap_id
                .and_then(|id| downloaded.get(&id).map(|map| (Some(id), map)))
                .or_else(|| {
                    entry.beatmapset_id.and_then(|id| {
                        downloaded_by_set
                            .get(&id)
                            .map(|(map_id, map)| (Some(*map_id), map))
                    })
                })
                .or_else(|| {
                    let title = entry.title.to_lowercase();
                    if title.is_empty() {
                        return None;
                    }
                    let by_difficulty = (!entry.difficulty_name.is_empty())
                        .then(|| {
                            legacy_by_difficulty
                                .get(&(title.clone(), entry.difficulty_name.to_lowercase()))
                                .copied()
                        })
                        .flatten();
                    let map = by_difficulty.or_else(|| legacy_by_title.get(&title).copied())?;
                    Some((entry.beatmap_id, map))
                });
            let Some((beatmap_id, map)) = representative else {
                unresolved_entries += 1;
                continue;
            };
            if beatmap_id.is_some() {
                entry.beatmap_id = beatmap_id;
            }
            entry.beatmapset_id = map.beatmapset_id.or(entry.beatmapset_id);
            entry.checksum = Some(map.checksum.clone());
            entry.ruleset = map.ruleset.clone().or(entry.ruleset.clone());
            entry.difficulty_name = map.difficulty_name.clone();
            entry.title = map.title.clone();
            entry.artist = map.artist.clone();
            entry.creator = map.creator.clone();
            if mark_resolved {
                entry.resolved = true;
            }
            resolved_entries += 1;
            changed = true;
        }
        if changed {
            touch(folder);
        }
    }
    (resolved_entries, unresolved_entries)
}

// 与 tests.rs 隔离的本地测试：不依赖 `stable_state_with_db` 等共享夹具，
// 各自装配临时目录与 `Core`，只覆盖无网络的纯逻辑路径。
#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use md5::{Digest, Md5};

    use super::super::service::CollectionFile;
    use super::*;

    fn entry(
        beatmap_id: Option<i32>,
        beatmapset_id: Option<i32>,
        checksum: Option<&str>,
        ruleset: Option<&str>,
        resolved: bool,
    ) -> CollectionEntry {
        CollectionEntry {
            id: format!("entry-{beatmap_id:?}-{beatmapset_id:?}"),
            beatmap_id,
            beatmapset_id,
            checksum: checksum.map(str::to_string),
            ruleset: ruleset.map(str::to_string),
            difficulty_name: "Insane".into(),
            title: "Song Title".into(),
            artist: "Artist".into(),
            creator: "Mapper".into(),
            resolved,
        }
    }

    fn folder_with(
        id: &str,
        entries: Vec<CollectionEntry>,
    ) -> super::super::models::CollectionFolder {
        super::super::models::CollectionFolder {
            id: id.into(),
            name: "Downloads".into(),
            creator: "test".into(),
            created_at: "2026-01-01T00:00:00+00:00".into(),
            updated_at: "2026-01-01T00:00:00+00:00".into(),
            source: super::super::models::CollectionSource::Opp,
            read_only: false,
            pending_write: false,
            stable_sync: true,
            pool: None,
            entries,
            external_id: None,
            external_fingerprint: None,
            last_read_at: None,
            backup_path: None,
            backup_fingerprint: None,
            backup_confirmed_at: None,
        }
    }

    fn write_osz(path: &Path, osu_bytes: &[u8]) {
        let file = fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("chart.osu", options).unwrap();
        std::io::Write::write_all(&mut zip, osu_bytes).unwrap();
        zip.start_file("audio.mp3", options).unwrap();
        std::io::Write::write_all(&mut zip, b"fake-mp3").unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn entry_ruleset_filter_matches_selected_modes() {
        use crate::domain::Ruleset;
        let all = [
            Ruleset::Osu,
            Ruleset::Taiko,
            Ruleset::Fruits,
            Ruleset::Mania,
        ];
        assert!(entry_matches_rulesets(Some("osu"), None));
        assert!(entry_matches_rulesets(Some("osu"), Some(&[])));
        assert!(entry_matches_rulesets(Some("osu"), Some(&all)));
        // catch 与 fruits 是同一模式的旧写法。
        assert!(entry_matches_rulesets(
            Some("catch"),
            Some(&[Ruleset::Fruits])
        ));
        // 缺失模式元数据的旧条目默认保留，避免按模式补齐时被静默丢弃。
        assert!(entry_matches_rulesets(None, Some(&[Ruleset::Mania])));
        assert!(!entry_matches_rulesets(
            Some("osu"),
            Some(&[Ruleset::Mania])
        ));
    }

    /// 曲包解压与条目回填：精确难度命中、谱面集代表难度、老格式标题回退；
    /// 仅解压进导出目录时不得把 Stable 本地状态误标为已安装，
    /// 且用户提供的曲包文件必须原样保留。
    #[test]
    fn extract_archives_for_bundle_backfills_entries_without_deleting_user_archives() {
        let workspace = tempfile::tempdir().unwrap();
        let songs_root = workspace.path().join("Songs");
        fs::create_dir_all(&songs_root).unwrap();
        let osu_bytes =
            b"osu file format v14\n[General]\nMode:0\n[Metadata]\nTitle:Song Title\nArtist:Artist\nCreator:Mapper\nVersion:Insane\nBeatmapID:501\nBeatmapSetID:500\n";
        let second_bytes =
            b"osu file format v14\n[Metadata]\nTitle:Song Title\nVersion:Extra\nBeatmapID:502\nBeatmapSetID:500\n";
        let osz_path = workspace.path().join("500 Artist - Song Title.osz");
        write_osz(&osz_path, osu_bytes);
        let invalid = workspace.path().join("invalid.osz");
        fs::write(&invalid, b"invalid archive").unwrap();

        let mut extracted = extract_archives_for_bundle(
            &songs_root,
            &[
                invalid.display().to_string(),
                osz_path.display().to_string(),
            ],
        )
        .unwrap();
        assert_eq!(extracted.extracted_sets, 1);
        assert_eq!(extracted.failures.len(), 1);
        assert!(extracted.failures[0].contains("invalid.osz"));
        assert!(osz_path.exists(), "用户提供的曲包不得被清理");

        // 谱面集代表难度：同一集合追加更高难度 ID，占位条目应命中最小 ID。
        let extra_map = parse_archive_beatmap(second_bytes);
        extracted.downloaded.insert(502, extra_map.1);

        let expected_md5 = format!("{:x}", Md5::digest(osu_bytes));
        let mut file = CollectionFile::default();
        file.folders.push(folder_with(
            "f1",
            vec![
                entry(Some(501), Some(500), None, None, false),
                entry(None, Some(500), None, None, false),
            ],
        ));
        let mut legacy_folder = folder_with("f2", vec![entry(None, None, None, None, false)]);
        legacy_folder.entries[0].title = "Legacy Song".into();
        legacy_folder.entries[0].difficulty_name = "Old".into();
        file.folders.push(legacy_folder);
        let legacy_maps = vec![DownloadedBeatmap {
            beatmapset_id: None,
            checksum: "legacy-md5".into(),
            ruleset: Some("osu".into()),
            difficulty_name: "Old".into(),
            title: "Legacy Song".into(),
            artist: "Artist".into(),
            creator: "Mapper".into(),
        }];

        let selected = HashSet::from(["f1".to_string(), "f2".to_string()]);
        let (resolved, unresolved) = apply_downloaded_maps(
            &mut file,
            &selected,
            &extracted.downloaded,
            &legacy_maps,
            false,
        );
        assert_eq!((resolved, unresolved), (3, 0));
        let entries = &file.folders[0].entries;
        // 精确难度命中，且不误标 Stable 已安装。
        assert!(!entries[0].resolved);
        assert_eq!(entries[0].checksum.as_deref(), Some(expected_md5.as_str()));
        // 占位条目按集合代表难度（最小 ID 501）回填。
        assert_eq!(entries[1].beatmap_id, Some(501));
        assert_eq!(entries[1].checksum.as_deref(), Some(expected_md5.as_str()));
        // 老格式曲包按（标题, 难度名）回退命中。
        assert_eq!(
            file.folders[1].entries[0].checksum.as_deref(),
            Some("legacy-md5")
        );

        // mark_resolved = true（已解压进 Stable Songs）时置为本地已解析。
        let mut file = CollectionFile::default();
        file.folders.push(folder_with(
            "f1",
            vec![entry(Some(501), Some(500), None, None, false)],
        ));
        let (resolved, unresolved) =
            apply_downloaded_maps(&mut file, &selected, &extracted.downloaded, &[], true);
        assert_eq!((resolved, unresolved), (1, 0));
        assert!(file.folders[0].entries[0].resolved);
        assert!(file.folders[0].pending_write, "条目回填应置为待写回");
    }

    /// 未配置本地来源时，缺失清单只来自已知 beatmapset 的未解析条目，
    /// 全程不触碰网络与凭据；模式筛选照常生效。
    #[tokio::test]
    async fn download_items_lists_missing_sets_and_respects_ruleset_filters() {
        use crate::domain::Ruleset;
        let directory = tempfile::tempdir().unwrap();
        let core = crate::Core::new(directory.path()).unwrap();
        core.collections
            .value
            .lock()
            .unwrap()
            .folders
            .push(folder_with(
                "f1",
                vec![
                    entry(None, Some(88), None, Some("osu"), false),
                    entry(None, Some(99), None, Some("osu"), false),
                    entry(Some(1), Some(88), None, None, true),
                ],
            ));

        let items = collection_download_items(&core, vec!["f1".into()], None)
            .await
            .unwrap();
        let mut ids = items
            .iter()
            .map(|item| item.beatmapset_id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, vec![88, 99]);

        let items = collection_download_items(&core, vec!["f1".into()], Some(&[Ruleset::Mania]))
            .await
            .unwrap();
        assert!(items.is_empty());
    }

    /// 取消标志置位后，清单计算在入口即中止并返回任务取消错误。
    #[tokio::test]
    async fn cancelled_collection_task_aborts_download_item_computation() {
        let directory = tempfile::tempdir().unwrap();
        let core = crate::Core::new(directory.path()).unwrap();
        core.collection_task_cancel.store(true, Ordering::Relaxed);
        let error = collection_download_items(&core, vec!["f1".into()], None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "COLLECTION_TASK_CANCELLED");
    }
}
