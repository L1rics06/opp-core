//! osu!stable `collection.db` 的二进制读写与收藏夹同步编排。
//! 文件格式：小端 `i32` 版本号、`i32` 收藏夹数量，随后每个收藏夹依次为
//! 名称字符串、`i32` 成员数量、数量个以难度 MD5 为内容的字符串；
//! 字符串采用 osu! 变长编码：空串为 `0x00`，否则 `0x0b` + ULEB128 长度 + UTF-8 字节。
//! 同步以 SHA-256 指纹识别外部修改，写回走“临时文件 + 备份 + 失败回滚”流程；
//! 写回、重建与恢复前经 `platform::game_process_state` 确认对应客户端已停止。

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

use chrono::Utc;
use md5::Md5;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::lazer;
use super::{
    CollectionBackupStatus, CollectionCandidate, CollectionDeleteResult, CollectionEntry,
    CollectionFolder, CollectionRefreshItem, CollectionRefreshPreview, CollectionSnapshot,
    CollectionSource, CollectionSourceStatus, CollectionSyncStatus, CollectionWriteResult,
    service::CollectionService, task::ensure_collection_task_active,
};
use crate::{
    Core,
    error::{CommandError, CommandResult},
    features::{
        game_session::launch_game,
        local_analysis::{LocalBeatmapSummary, LocalClient},
    },
    infrastructure::{
        logging::global as logger_global,
        platform::{ProcessState, game_process_state},
    },
};

/// collection.db 中单个收藏夹：名称与成员难度文件的 MD5 校验和列表。
#[derive(Debug, Clone)]
pub(crate) struct StableCollection {
    pub(crate) name: String,
    pub(crate) checksums: Vec<String>,
}

/// 整个 collection.db 的内存镜像；版本号解析时保留，写回未知版本回退 `20200101`。
#[derive(Debug, Clone)]
pub(super) struct StableDb {
    pub(super) version: i32,
    pub(super) folders: Vec<StableCollection>,
}

/// 读取小端 `i32`；字节不足或偏移溢出时返回解析错误而非 panic。
fn read_i32(bytes: &[u8], offset: &mut usize) -> CommandResult<i32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹文件长度无效"))?;
    let slice = bytes
        .get(*offset..end)
        .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹文件不完整"))?;
    *offset = end;
    Ok(i32::from_le_bytes(slice.try_into().expect("i32 slice")))
}

/// 读取无符号 LEB128 变长整数，stable 用它编码字符串的字节长度。
pub(super) fn read_uleb(bytes: &[u8], offset: &mut usize) -> CommandResult<usize> {
    // Stable 数据库使用无符号 LEB128；每次读取都检查边界和移位长度。
    let mut value = 0usize;
    let mut shift = 0usize;
    loop {
        let byte = *bytes
            .get(*offset)
            .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹字符串不完整"))?;
        *offset += 1;
        value |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift > 56 {
            return Err(CommandError::new(
                "COLLECTION_PARSE_FAILED",
                "收藏夹字符串长度无效",
            ));
        }
    }
}

/// 读取 osu! 字符串：`0x00` 表示空串；其余必须以 `0x0b` 开头，
/// 后随 ULEB128 字节长度与 UTF-8 内容。
fn read_osu_string(bytes: &[u8], offset: &mut usize) -> CommandResult<String> {
    let marker = *bytes
        .get(*offset)
        .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹字符串不完整"))?;
    *offset += 1;
    if marker == 0 {
        return Ok(String::new());
    }
    if marker != 0x0b {
        return Err(CommandError::new(
            "COLLECTION_PARSE_FAILED",
            "收藏夹字符串标记无效",
        ));
    }
    let length = read_uleb(bytes, offset)?;
    let end = offset
        .checked_add(length)
        .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹字符串长度无效"))?;
    let slice = bytes
        .get(*offset..end)
        .ok_or_else(|| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹字符串不完整"))?;
    *offset = end;
    String::from_utf8(slice.to_vec())
        .map_err(|_| CommandError::new("COLLECTION_PARSE_FAILED", "收藏夹字符串不是 UTF-8"))
}

/// 写入无符号 LEB128 变长整数，`read_uleb` 的逆操作。
pub(super) fn push_uleb(value: usize, output: &mut Vec<u8>) {
    let mut value = value;
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// 写入 osu! 字符串：空串写单个 `0x00`，否则 `0x0b` + ULEB128 长度 + 字节内容。
fn push_osu_string(value: &str, output: &mut Vec<u8>) {
    if value.is_empty() {
        output.push(0);
        return;
    }
    output.push(0x0b);
    push_uleb(value.len(), output);
    output.extend_from_slice(value.as_bytes());
}

/// 解析 collection.db 二进制；收藏夹与成员数量设上限，防止损坏文件引发巨量分配。
pub(super) fn parse_stable_db(bytes: &[u8]) -> CommandResult<StableDb> {
    // 只解析 collections.db 所需字段，保留未知字段的二进制边界检查以兼容版本变更。
    let mut offset = 0;
    let version = read_i32(bytes, &mut offset)?;
    let count = read_i32(bytes, &mut offset)?;
    if !(0..=10_000).contains(&count) {
        return Err(CommandError::new(
            "COLLECTION_PARSE_FAILED",
            "收藏夹数量超出限制",
        ));
    }
    let mut folders = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = read_osu_string(bytes, &mut offset)?;
        let maps = read_i32(bytes, &mut offset)?;
        if !(0..=100_000).contains(&maps) {
            return Err(CommandError::new(
                "COLLECTION_PARSE_FAILED",
                "收藏夹谱面数超出限制",
            ));
        }
        let mut checksums = Vec::with_capacity(maps as usize);
        for _ in 0..maps {
            checksums.push(read_osu_string(bytes, &mut offset)?);
        }
        folders.push(StableCollection { name, checksums });
    }
    Ok(StableDb { version, folders })
}

/// 将内存镜像编码为 collection.db 字节流；集合数量超出 `i32` 范围时拒绝写入。
pub(super) fn encode_stable_db(db: &StableDb) -> CommandResult<Vec<u8>> {
    // 写回时使用与 stable 客户端相同的字段顺序和字符串编码，保证客户端可继续读取。
    let mut output = Vec::new();
    output.extend_from_slice(&db.version.to_le_bytes());
    let count = i32::try_from(db.folders.len())
        .map_err(|_| CommandError::new("COLLECTION_WRITE_FAILED", "收藏夹数量过多"))?;
    output.extend_from_slice(&count.to_le_bytes());
    for folder in &db.folders {
        push_osu_string(&folder.name, &mut output);
        let maps = i32::try_from(folder.checksums.len())
            .map_err(|_| CommandError::new("COLLECTION_WRITE_FAILED", "收藏夹谱面过多"))?;
        output.extend_from_slice(&maps.to_le_bytes());
        for checksum in &folder.checksums {
            push_osu_string(checksum, &mut output);
        }
    }
    Ok(output)
}

/// 定位 osu!stable 安装目录下的 `collection.db`；目录未配置时报来源不可用。
pub(super) fn stable_path(core: &Core) -> CommandResult<PathBuf> {
    let source = core.local_analysis.source_status(LocalClient::Stable)?;
    let root = source.install_root.ok_or_else(|| {
        CommandError::new("COLLECTION_SOURCE_UNAVAILABLE", "未配置 osu!stable 目录")
    })?;
    Ok(PathBuf::from(root).join("collection.db"))
}

/// 计算文件内容的 SHA-256 指纹，用于识别 OPP 之外的外部修改。
fn file_fingerprint(path: &Path) -> CommandResult<String> {
    let bytes = fs::read(path)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// 汇总 stable 与 lazer 两个来源的可用性：
/// stable 目录有效即可读写 collection.db；lazer 目录有效即可本地读取
/// client.realm，但 Realm 只读、仅提供只读镜像。
pub(super) fn source_statuses(core: &Core) -> Vec<CollectionSourceStatus> {
    [LocalClient::Stable, LocalClient::Lazer]
        .into_iter()
        .map(|client| {
            let source = core.local_analysis.source_status(client).ok();
            let available = source.as_ref().is_some_and(|value| value.valid);
            let (read_only, message) = match client {
                LocalClient::Stable => (
                    false,
                    if available {
                        "可读取和写回 collection.db"
                    } else {
                        "请先在设置中配置 osu!stable 目录"
                    },
                ),
                LocalClient::Lazer => (
                    true,
                    if available {
                        "可本地读取 lazer 收藏夹（只读）"
                    } else {
                        "请先在设置中配置 osu!lazer 数据目录"
                    },
                ),
            };
            CollectionSourceStatus {
                client,
                available,
                read_only,
                message: message.into(),
                refreshed_at: None,
            }
        })
        .collect()
}

/// 返回全部收藏夹与各来源可用性组成的快照。
pub fn list_collections(core: &Core) -> CommandResult<CollectionSnapshot> {
    core.collections.snapshot(source_statuses(core))
}

/// 检查与 `collection.db` 的同步状态。
/// 以磁盘文件 SHA-256 与内存指纹对比，区分“OPP 待写回”与“游戏侧外部修改”，
/// 并统计缺失谱面中可自动下载（已知谱面集）与仅有旧 MD5 的数量。
pub fn get_collection_sync_status(core: &Core) -> CommandResult<CollectionSyncStatus> {
    let path = match stable_path(core) {
        Ok(path) => path,
        Err(_) => {
            return Ok(CollectionSyncStatus {
                available: false,
                in_sync: false,
                pending_changes: false,
                game_changed: false,
                missing_downloadable_count: 0,
                missing_unresolved_count: 0,
                sources: vec![],
            });
        }
    };
    let current_fingerprint = if path.is_file() {
        file_fingerprint(&path)?
    } else {
        String::new()
    };
    let file = core
        .collections
        .value
        .lock()
        .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?;
    let pending_changes = file
        .folders
        .iter()
        .any(|folder| folder.participates_in_stable() && folder.pending_write)
        // 待落库的删除同样算作待写回：全局监视器据此在游戏退出后补写。
        || !file.pending_stable_deletions.is_empty()
        || path.parent().is_some_and(|root| file.pending_stable_rebuilds.contains(root));
    let game_changed = file.stable_fingerprint.as_deref().unwrap_or("") != current_fingerprint;
    let mut downloadable_sets = HashSet::new();
    let mut missing_unresolved_count = 0;
    for entry in file
        .folders
        .iter()
        .filter(|folder| folder.participates_in_stable())
        .flat_map(|folder| &folder.entries)
        .filter(|entry| !entry.resolved)
    {
        if let Some(beatmapset_id) = entry.beatmapset_id {
            downloadable_sets.insert(beatmapset_id);
        } else {
            missing_unresolved_count += 1;
        }
    }
    Ok(CollectionSyncStatus {
        available: true,
        in_sync: !pending_changes && !game_changed,
        pending_changes,
        game_changed,
        missing_downloadable_count: downloadable_sets.len(),
        missing_unresolved_count,
        sources: vec![],
    })
}

/// 由校验和构造收藏条目，按优先级回退：本地索引命中则填全元数据，
/// 否则沿用旧条目（仅刷新校验和），两者皆无时生成“未解析谱面”占位。
pub(super) fn stable_collection_entry(
    checksum: String,
    local: Option<&LocalBeatmapSummary>,
    previous: Option<&CollectionEntry>,
) -> CollectionEntry {
    if let Some(local) = local {
        return CollectionEntry {
            id: previous
                .map(|entry| entry.id.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            checksum: Some(checksum.to_ascii_lowercase()),
            beatmap_id: local.beatmap_id,
            beatmapset_id: local.beatmap_set_id,
            ruleset: Some(local.ruleset.to_string()),
            difficulty_name: local.difficulty_name.clone(),
            title: local.title_unicode.clone(),
            artist: local.artist_unicode.clone(),
            creator: local.creator.clone(),
            resolved: true,
        };
    }
    if let Some(previous) = previous {
        let mut preserved = previous.clone();
        preserved.checksum = Some(checksum.to_ascii_lowercase());
        return preserved;
    }
    CollectionEntry {
        id: Uuid::new_v4().to_string(),
        checksum: Some(checksum.to_ascii_lowercase()),
        beatmap_id: None,
        beatmapset_id: None,
        ruleset: None,
        difficulty_name: "未解析难度".into(),
        title: "未解析谱面".into(),
        artist: String::new(),
        creator: String::new(),
        resolved: false,
    }
}

/// 收集条目中非空校验和（统一小写）。collection.db 只保存难度 MD5，
/// OPP 在线添加、尚未下载（无校验和）的条目不参与游戏侧差异比对。
pub(super) fn entry_checksum_set(entries: &[CollectionEntry]) -> BTreeSet<String> {
    entries
        .iter()
        .filter_map(|entry| {
            entry
                .checksum
                .as_deref()
                .filter(|checksum| !checksum.is_empty())
                .map(|checksum| checksum.to_ascii_lowercase())
        })
        .collect()
}

/// 游戏侧缺失的参与同步文件夹是否应随读取一并删除：
/// Stable 来源（本就来自游戏）与已写回过的 OPP 文件夹（`pending_write=false`
/// 意味着它曾被写入 collection.db）视为游戏侧删除，删除随之传播；
/// 携带未写回修改的文件夹（`pending_write=true`，不限来源）一律保留并在
/// 预览中列入 `preserved` 提示冲突，绝不无提示删除刚在 OPP 完成的编辑。
fn missing_folder_is_removal(folder: &CollectionFolder) -> bool {
    !folder.pending_write
}

/// 游戏侧收藏夹名称是否属于 OPP 已删除、尚未写入 collection.db 的名单：
/// 读取与差异预览都跳过这些名字——用户的删除意图优先，合并不得复活它们。
fn is_pending_deletion(file: &super::service::CollectionFile, name: &str) -> bool {
    file.pending_stable_deletions
        .iter()
        .any(|pending| pending == name)
}

/// stable 客户端是否已确认停止：只有进程枚举确认无同名进程才视为停止，
/// 探测失效（`Unknown`）按未停止处理——写回会被游戏退出时的回写覆盖，
/// 宁可让调用方稍后重试，也不冒覆盖用户数据的风险。
fn stable_stopped() -> bool {
    game_process_state("stable") == ProcessState::Stopped
}

/// 一次配对的结果：`folder_index` 指向内部文件夹；`renamed` 表示按内容
/// 识别出的未写回重命名（名称失配但成员校验和集合与游戏侧完全一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StablePair {
    folder_index: usize,
    renamed: bool,
}

/// 按名称把 collection.db 的收藏夹与参与 stable 同步的内部文件夹逐一配对
/// （重名按出现顺序配对，`claimed` 防止多个内部文件夹指向同一来源）。
/// 名称失配时再按内容补救：成员校验和集合完全一致、且 OPP 侧尚有未写回
/// 修改（`pending_write=true`）的文件夹视作同一收藏夹的未写回重命名，
/// 而不是“游戏侧新增 + 本地删除”——否则刷新会丢掉本地改名并重新导入旧名。
/// 空集合不参与识别，全新建的空草稿不会吞掉游戏侧新增的空收藏夹。
/// 返回每个 db 收藏夹的配对结果，以及完全未被匹配的参与同步文件夹下标；
/// 预览与应用共用此配对，保证两边分类一致。
fn pair_stable_folders(
    db: &StableDb,
    folders: &[CollectionFolder],
) -> (Vec<Option<StablePair>>, Vec<usize>) {
    let mut claimed = HashSet::new();
    let mut pairs: Vec<Option<StablePair>> = Vec::with_capacity(db.folders.len());
    for item in &db.folders {
        let existing = folders
            .iter()
            .enumerate()
            .find(|(index, folder)| {
                folder.participates_in_stable()
                    && folder.name == item.name
                    && !claimed.contains(index)
            })
            .map(|(index, _)| StablePair {
                folder_index: index,
                renamed: false,
            });
        if let Some(pair) = &existing {
            claimed.insert(pair.folder_index);
        }
        pairs.push(existing);
    }
    let candidate_sums = folders
        .iter()
        .map(|folder| entry_checksum_set(&folder.entries))
        .collect::<Vec<_>>();
    for (db_index, item) in db.folders.iter().enumerate() {
        if pairs[db_index].is_some() {
            continue;
        }
        let game = item
            .checksums
            .iter()
            .map(|checksum| checksum.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        if game.is_empty() {
            continue;
        }
        let found = folders
            .iter()
            .enumerate()
            .zip(&candidate_sums)
            .find(|((index, folder), sums)| {
                folder.participates_in_stable()
                    && folder.pending_write
                    && !claimed.contains(index)
                    && **sums == game
            })
            .map(|((index, _), _)| index);
        if let Some(index) = found {
            claimed.insert(index);
            pairs[db_index] = Some(StablePair {
                folder_index: index,
                renamed: true,
            });
        }
    }
    let unmatched = (0..folders.len())
        .filter(|index| folders[*index].participates_in_stable() && !claimed.contains(index))
        .collect();
    (pairs, unmatched)
}

/// 读取磁盘上的 collection.db 并合并进内部副本：
/// 按名称与参与同步的文件夹逐一配对更新（内容一致的未写回重命名同样配对，
/// 本地改名与待写回标记保留），新名称导入；游戏侧未出现的文件夹按
/// `missing_folder_is_removal` 决定删除或保留（带未写回修改的一律保留并
/// 提示冲突）。文件不存在时视为空库（版本 `20200101`）。
fn refresh_stable_collections(path: &Path, core: &Core) -> CommandResult<()> {
    // Refresh the incremental local index first so collection.db hashes are
    // resolved against the files that are currently in the Songs directory.
    // A concurrent scan is harmless: the existing index remains available.
    let _ = core
        .local_analysis
        .scan(LocalClient::Stable, false, std::sync::Arc::new(|_| {}));
    let (db, fingerprint) = if path.is_file() {
        let bytes = fs::read(path)?;
        (
            parse_stable_db(&bytes)?,
            format!("{:x}", Sha256::digest(&bytes)),
        )
    } else {
        (
            StableDb {
                version: 20200101,
                folders: Vec::new(),
            },
            String::new(),
        )
    };
    let checksums = db
        .folders
        .iter()
        .flat_map(|folder| folder.checksums.iter())
        .map(|checksum| checksum.to_ascii_lowercase())
        .collect::<std::collections::BTreeSet<_>>();
    let resolved = core
        .local_analysis
        .find_beatmaps_by_md5(LocalClient::Stable, &checksums)
        .unwrap_or_default();
    core.collections.update(|file| {
        let now = Utc::now().to_rfc3339();
        // 跳过 OPP 已删除、尚未落库的名字：合并不得复活用户删除的收藏夹。
        let mut db = db;
        db.folders
            .retain(|folder| !is_pending_deletion(file, &folder.name));
        let (pairs, unmatched) = pair_stable_folders(&db, &file.folders);
        let mut retained_ids = HashSet::new();
        let mut imported = Vec::new();
        for (item, existing) in db.folders.into_iter().zip(pairs) {
            let previous_entries = existing
                .map(|pair| file.folders[pair.folder_index].entries.clone())
                .unwrap_or_default();
            // OPP 在线添加、尚未下载的条目（无校验和）游戏侧从未见过，
            // 读取时原样保留，避免被 collection.db 的镜像静默清掉。
            let online_only = previous_entries
                .iter()
                .filter(|entry| entry.checksum.as_deref().is_none_or(str::is_empty))
                .cloned()
                .collect::<Vec<_>>();
            let mut entries = item
                .checksums
                .into_iter()
                .map(|checksum| {
                    let local = resolved.get(&checksum.to_ascii_lowercase());
                    let previous = previous_entries.iter().find(|entry| {
                        entry
                            .checksum
                            .as_deref()
                            .is_some_and(|value| value.eq_ignore_ascii_case(&checksum))
                    });
                    stable_collection_entry(checksum, local, previous)
                })
                .collect::<Vec<_>>();
            let keeps_pending_write = !online_only.is_empty();
            entries.extend(online_only);
            if let Some(pair) = existing {
                retained_ids.insert(file.folders[pair.folder_index].id.clone());
                let folder = &mut file.folders[pair.folder_index];
                // 重命名配对的本地改名尚未写回：保持待写回标记，否则下次刷新
                // 会因名称失配把它当作游戏侧删除；保留的在线条目同理。
                folder.pending_write = pair.renamed || keeps_pending_write;
                folder.entries = entries;
                folder.updated_at = now.clone();
            } else {
                imported.push(CollectionFolder {
                    id: Uuid::new_v4().to_string(),
                    name: item.name,
                    creator: "本地游戏收藏夹".into(),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                    source: CollectionSource::Stable,
                    read_only: false,
                    pending_write: false,
                    stable_sync: true,
                    pool: None,
                    entries,
                    external_id: None,
                    external_fingerprint: None,
                    last_read_at: Some(now.clone()),
                    backup_path: None,
                    backup_fingerprint: None,
                    backup_confirmed_at: None,
                });
            }
        }
        // 未在游戏侧出现的参与同步文件夹：Stable 来源与已写回过的 OPP 文件夹
        // 随之删除（游戏侧删除传播到 OPP），带未写回修改的一律保留。
        let removed_ids = unmatched
            .iter()
            .filter(|index| missing_folder_is_removal(&file.folders[**index]))
            .filter_map(|index| file.folders.get(*index).map(|folder| folder.id.clone()))
            .collect::<HashSet<_>>();
        file.folders.retain(|folder| {
            !folder.participates_in_stable()
                || retained_ids.contains(&folder.id)
                || !removed_ids.contains(&folder.id)
        });
        file.folders.extend(imported);
        file.stable_version = Some(db.version);
        file.stable_fingerprint = Some(fingerprint);
        file.refreshed_at = Some(now);
        Ok(())
    })
}

/// 刷新指定客户端的收藏夹（stable 合并、lazer 全量替换），随后返回最新快照。
pub fn refresh_collections(client: LocalClient, core: &Core) -> CommandResult<CollectionSnapshot> {
    refresh_impl(client, core)?;
    list_collections(core)
}

/// 刷新实现：lazer 本地解析 `client.realm` 并全量替换镜像；
/// stable 做 collection.db 解析与合并。文件 IO 为阻塞操作，
/// 调用方应放入阻塞线程执行。
pub(crate) fn refresh_impl(client: LocalClient, core: &Core) -> CommandResult<()> {
    // stable 刷新把游戏侧状态镜像进内部副本：同名文件夹（含内容一致的
    // 未写回重命名）以游戏侧为准（OPP 未写回的在线条目与改名除外），
    // 游戏侧已删除且无未写回修改的同步文件夹随之移除。
    if client == LocalClient::Lazer {
        return lazer::refresh_lazer_collections(core);
    }
    let path = stable_path(core)?;
    refresh_stable_collections(&path, core)
}

/// 只读计算「读取 Stable」将产生的差异：不做本地索引扫描、不改动内部状态
/// 与 collection.db，仅按名称（或未写回重命名的内容识别）配对后对比 MD5
/// 集合（无校验和的 OPP 在线条目不参与比对，视为 OPP 侧私有内容）。
/// 重命名配对两侧内容一致，故不产生差异项，与应用路径的分类完全一致。
pub(super) fn preview_stable_refresh(
    path: &Path,
    collections: &std::sync::Arc<CollectionService>,
) -> CommandResult<CollectionRefreshPreview> {
    let db = if path.is_file() {
        parse_stable_db(&fs::read(path)?)?
    } else {
        // 与应用路径一致：文件缺失视作空库，全部同步文件夹都会计入删除。
        StableDb {
            version: 20200101,
            folders: Vec::new(),
        }
    };
    let file = collections
        .value
        .lock()
        .map_err(|_| CommandError::new("COLLECTION_STATE_ERROR", "收藏夹状态不可用"))?;
    // 跳过 OPP 已删除、尚未落库的名字：它们不是游戏侧新增，读取后也不会导入。
    let mut db = db;
    db.folders
        .retain(|item| !is_pending_deletion(&file, &item.name));
    let (pairs, unmatched) = pair_stable_folders(&db, &file.folders);
    let mut preview = CollectionRefreshPreview {
        client: LocalClient::Stable,
        has_changes: false,
        additions: Vec::new(),
        updates: Vec::new(),
        removals: Vec::new(),
        preserved: Vec::new(),
    };
    for (item, existing) in db.folders.iter().zip(&pairs) {
        if let Some(pair) = existing {
            let folder = &file.folders[pair.folder_index];
            let game = item
                .checksums
                .iter()
                .map(|checksum| checksum.to_ascii_lowercase())
                .collect::<BTreeSet<_>>();
            let ours = entry_checksum_set(&folder.entries);
            let entries_added = game.difference(&ours).count();
            let entries_removed = ours.difference(&game).count();
            if entries_added > 0 || entries_removed > 0 {
                preview.updates.push(CollectionRefreshItem {
                    name: item.name.clone(),
                    source: folder.source.clone(),
                    entry_count: item.checksums.len(),
                    entries_added,
                    entries_removed,
                    pending_overwrite: folder.pending_write,
                });
            }
        } else {
            preview.additions.push(CollectionRefreshItem {
                name: item.name.clone(),
                source: CollectionSource::Stable,
                entry_count: item.checksums.len(),
                entries_added: 0,
                entries_removed: 0,
                pending_overwrite: false,
            });
        }
    }
    for index in unmatched {
        let folder = &file.folders[index];
        let item = CollectionRefreshItem {
            name: folder.name.clone(),
            source: folder.source.clone(),
            entry_count: folder.entries.len(),
            entries_added: 0,
            entries_removed: 0,
            pending_overwrite: false,
        };
        if missing_folder_is_removal(folder) {
            preview.removals.push(item);
        } else {
            preview.preserved.push(item);
        }
    }
    // 仅有“保留”项（带未写回修改、游戏侧缺失的收藏夹）不构成游戏侧差异。
    preview.has_changes = !(preview.additions.is_empty()
        && preview.updates.is_empty()
        && preview.removals.is_empty());
    Ok(preview)
}

/// 预览「读取 Stable / lazer」将产生的差异。只读操作，既不改动内部状态
/// 也不触碰游戏侧文件；调用方据此让用户确认后再执行真正的刷新。
pub fn preview_collection_refresh(
    client: LocalClient,
    core: &Core,
) -> CommandResult<CollectionRefreshPreview> {
    if client == LocalClient::Lazer {
        let realm_path = lazer::lazer_realm_path(core)?;
        return lazer::preview_lazer_refresh(&realm_path, &core.collections);
    }
    let path = stable_path(core)?;
    preview_stable_refresh(&path, &core.collections)
}

/// 备份目录：优先使用设置中指定的目录，否则用应用数据目录下的默认位置。
/// 列表、创建与恢复必须共用此目录，否则配置目录后新建的备份不会出现在
/// 状态列表里，也无法按列表恢复。
fn collection_backup_directory(core: &Core) -> CommandResult<PathBuf> {
    Ok(core
        .store
        .settings_snapshot()?
        .collection_backup_directory
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| core.data_dir.join("collection-backups")))
}

/// 解析本客户端命名的备份文件名：`<client>-<时间戳>[-<指纹前 12 位>][-<防覆盖序号>].bak`。
/// 时间戳段必须是纯数字（`YYYYMMDD-HHMMSS` 新旧通用，也兼容旧 Unix 秒命名）；
/// 其他客户端前缀、目录与无关名字一律返回 `None`。返回按时间排序的键
/// （时间数字，防覆盖序号作为定长尾缀保证新增的排在既有备份之后）与内容
/// 指纹前缀（旧格式没有指纹段时为 `None`）。
fn parse_backup_name(client: LocalClient, file_name: &str) -> Option<(String, Option<String>)> {
    let rest = file_name
        .strip_prefix(&format!("{client}-"))?
        .strip_suffix(".bak")?;
    let parts: Vec<_> = rest.split('-').collect();
    let (time, tail) = match parts.as_slice() {
        [date, clock, tail @ ..] if date.len() == 8 && clock.len() == 6 => {
            let time =
                chrono::NaiveDateTime::parse_from_str(&format!("{date}{clock}"), "%Y%m%d%H%M%S")
                    .ok()?;
            (time.and_utc().timestamp(), tail)
        }
        [seconds, tail @ ..] if seconds.len() == 10 => (seconds.parse::<i64>().ok()?, tail),
        _ => return None,
    };
    let (fingerprint, ordinal) = match tail {
        [] => (None, 0),
        [hash] => (Some(*hash), 0),
        [hash, n] => (Some(*hash), n.parse::<u32>().ok()?),
        _ => return None,
    };
    if fingerprint
        .is_some_and(|hash| hash.len() != 12 || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    Some((
        format!("{time:012}{ordinal:010}"),
        fingerprint.map(str::to_ascii_lowercase),
    ))
}

/// 查询备份状态，含目标文件指纹与备份目录（可在设置中指定）内的备份列表。
/// 列表只收本客户端命名、能解析为时间戳备份的真实普通文件（目录与链接不列），
/// 按名字内嵌时间升序排序，`latest` 即最新一份。
pub fn get_collection_backup_status(
    client: LocalClient,
    core: &Core,
) -> CommandResult<CollectionBackupStatus> {
    let target = match client {
        LocalClient::Stable => stable_path(core).ok(),
        // lazer 收藏夹在数据目录的 client.realm（与安装目录不同）。
        LocalClient::Lazer => core
            .local_analysis
            .source_status(LocalClient::Lazer)
            .ok()
            .and_then(|s| s.data_root)
            .map(|r| PathBuf::from(r).join("client.realm")),
    };
    let dir = collection_backup_directory(core)?;
    let mut backups = fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flat_map(|it| it.filter_map(Result::ok))
        // DirEntry::file_type 不追随链接：目录与符号链接一律不算备份。
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            parse_backup_name(client, &name).map(|_| entry.path().to_string_lossy().into_owned())
        })
        .collect::<Vec<_>>();
    // 枚举顺序不保证有序：按名字内嵌时间排，平手再按名字，保证 latest 稳定。
    backups.sort_by_key(|path| {
        let name = Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        (
            parse_backup_name(client, name)
                .map(|(key, _)| key)
                .unwrap_or_default(),
            name.to_string(),
        )
    });
    let fingerprint = target
        .as_ref()
        .filter(|p| p.is_file())
        .and_then(|p| file_fingerprint(p).ok());
    Ok(CollectionBackupStatus {
        client,
        target: target.map(|p| p.display().to_string()),
        fingerprint,
        latest: backups.last().cloned(),
        backups,
    })
}

/// 复制收藏夹文件生成“客户端-时间戳-指纹前 12 位”命名的备份。
pub fn create_collection_backup(
    client: LocalClient,
    core: &Core,
) -> CommandResult<CollectionBackupStatus> {
    let status = get_collection_backup_status(client, core)?;
    let target =
        status.target.clone().map(PathBuf::from).ok_or_else(|| {
            CommandError::new("COLLECTION_SOURCE_UNAVAILABLE", "收藏夹文件不可用")
        })?;
    if !target.is_file() {
        return Ok(status);
    }
    let dir = collection_backup_directory(core)?;
    fs::create_dir_all(&dir)?;
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    // 先写同目录临时文件，再按实际内容命名。并发备份也不能覆盖已有文件。
    let mut pending = tempfile::NamedTempFile::new_in(&dir)?;
    std::io::copy(&mut fs::File::open(&target)?, pending.as_file_mut())?;
    pending.as_file().sync_all()?;
    let fp = file_fingerprint(pending.path())?;
    let base = format!("{}-{}-{}", client, stamp, &fp[..12]);
    for ordinal in 0u64.. {
        let suffix = if ordinal == 0 {
            String::new()
        } else {
            format!("-{ordinal}")
        };
        match pending.persist_noclobber(dir.join(format!("{base}{suffix}.bak"))) {
            Ok(_) => break,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => pending = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    get_collection_backup_status(client, core)
}

/// 用备份文件覆盖当前收藏夹；对应客户端进程未确认停止（含探测失效
/// `Unknown`）时拒绝执行，写入前再复查一次，避免校验窗口内游戏启动。
/// 备份路径必须是托管备份目录内的真实普通文件（目录、符号链接与越界路径
/// 一律拒绝），文件名须能按本客户端的时间戳备份格式解析——其他客户端或
/// 无关文件不得当作备份写入游戏数据；新格式名字嵌有内容指纹前 12 位时
/// 校验内容指纹一致，stable 备份还须能完整解析为 collection.db。
/// 恢复经“临时文件 + 原子替换”落盘，失败不破坏目标文件。恢复后内存
/// 指纹即告失配，下次写回会按外部修改拒绝，刷新后恢复镜像一致。
pub fn restore_collection_backup(
    client: LocalClient,
    backup_path: &str,
    core: &Core,
) -> CommandResult<()> {
    if game_process_state(&client.to_string()) != ProcessState::Stopped {
        return Err(CommandError::new(
            "GAME_RUNNING",
            "请关闭游戏后再恢复收藏夹",
        ));
    }
    let target = get_collection_backup_status(client, core)?
        .target
        .ok_or_else(|| CommandError::new("COLLECTION_SOURCE_UNAVAILABLE", "收藏夹文件不可用"))?;
    let not_found = || CommandError::new("BACKUP_NOT_FOUND", "备份文件不存在");
    let invalid = || CommandError::new("BACKUP_PATH_INVALID", "只能恢复托管备份目录中的备份文件");
    // 只接受真实普通文件：symlink_metadata 不追随链接，链接与目录直接拒绝。
    let metadata = fs::symlink_metadata(backup_path).map_err(|_| not_found())?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    let dir = fs::canonicalize(collection_backup_directory(core)?)?;
    let source = fs::canonicalize(backup_path)?;
    if source.parent() != Some(dir.as_path()) {
        return Err(invalid());
    }
    // 名字必须按本客户端备份格式解析：防其他客户端的备份写错数据文件。
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    let (_, fingerprint) = parse_backup_name(client, name).ok_or_else(invalid)?;
    let bytes = fs::read(&source)?;
    // 名字嵌有内容指纹前 12 位时不符即拒：备份被改写或损坏不写入游戏目录。
    if let Some(expected) = fingerprint {
        let actual = format!("{:x}", Sha256::digest(&bytes));
        if !actual[..expected.len()].eq_ignore_ascii_case(&expected) {
            return Err(CommandError::new(
                "BACKUP_FINGERPRINT_MISMATCH",
                "备份内容与文件名指纹不符",
            ));
        }
    }
    // 数据校验：stable 备份必须能完整解析为 collection.db。
    if client == LocalClient::Stable && parse_stable_db(&bytes).is_err() {
        return Err(CommandError::new(
            "BACKUP_CONTENT_INVALID",
            "备份数据已损坏或不是收藏夹文件",
        ));
    }
    if game_process_state(&client.to_string()) != ProcessState::Stopped {
        return Err(CommandError::new(
            "GAME_RUNNING",
            "请关闭游戏后再恢复收藏夹",
        ));
    }
    let target = PathBuf::from(target);
    let mut temporary = tempfile::NamedTempFile::new_in(target.parent().ok_or_else(invalid)?)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    if client == LocalClient::Lazer
        && crate::features::local_analysis::lazer_realm::read_realm_collections(temporary.path())
            .is_err()
    {
        return Err(CommandError::new(
            "BACKUP_CONTENT_INVALID",
            "无法读取备份中的 lazer 收藏数据",
        ));
    }
    if game_process_state(&client.to_string()) != ProcessState::Stopped {
        return Err(CommandError::new(
            "GAME_RUNNING",
            "请关闭游戏后再恢复收藏夹",
        ));
    }
    temporary.persist(&target).map_err(|error| error.error)?;
    Ok(())
}

/// 新建 OPP 本地收藏夹，默认参与 stable 同步并立即进入待写回状态。
pub fn create_collection(
    name: &str,
    creator: &str,
    core: &Core,
) -> CommandResult<CollectionFolder> {
    core.collections.create(name, creator)
}

/// 重命名收藏夹；只读文件夹会被拒绝。
pub fn rename_collection(folder_id: &str, name: &str, core: &Core) -> CommandResult<()> {
    core.collections.rename(folder_id, name)
}

/// 删除收藏夹并尽量把删除同步落到 `collection.db`：
/// 不参与 Stable 同步的收藏夹（图池、lazer 镜像等）仅本地删除；参与同步的
/// 文件夹在 osu! 未运行时立即重写 collection.db，指纹冲突（通常是游戏退出时
/// 回写了文件）则先合并游戏侧再重试一次——待落库名单保证已删名字不复活；
/// osu! 运行中则记录待落库名单，由全局监视器在游戏退出后自动补写。
pub fn delete_collection(folder_id: &str, core: &Core) -> CommandResult<CollectionDeleteResult> {
    let folder = core.collections.folder(folder_id)?;
    // 本地删除同时把参与同步的名字记入待落库名单（见 service::delete）。
    core.collections.delete(folder_id)?;
    if !folder.participates_in_stable() {
        return Ok(CollectionDeleteResult {
            name: folder.name,
            stable_removed: false,
            deferred: false,
            written_folders: 0,
        });
    }
    // 与自动补写一致：删除触发的写回不受历史取消标志影响。
    core.collection_task_cancel.store(false, Ordering::Relaxed);
    if !stable_stopped() {
        return Ok(CollectionDeleteResult {
            name: folder.name,
            stable_removed: false,
            deferred: true,
            written_folders: 0,
        });
    }
    let written = match write_stable_db(core) {
        Ok(result) => result,
        Err(error) if error.code == "COLLECTION_CONFLICT" => {
            let path = stable_path(core)?;
            refresh_stable_collections(&path, core)?;
            write_stable_db(core)?
        }
        Err(error) => return Err(error),
    };
    Ok(CollectionDeleteResult {
        name: folder.name,
        stable_removed: true,
        deferred: false,
        written_folders: written.written_folders,
    })
}

/// 批量添加条目；未携带校验和的本地候选现场读取 .osu 文件计算 MD5。
pub fn add_collection_entries(
    folder_id: &str,
    mut candidates: Vec<CollectionCandidate>,
    core: &Core,
) -> CommandResult<()> {
    for candidate in &mut candidates {
        if candidate.checksum.is_none()
            && let (Some(client), Some(resource_id)) = (
                candidate.local_client,
                candidate.local_resource_id.as_deref(),
            )
            && let Ok(path) = core.local_analysis.beatmap_file_path(client, resource_id)
            && let Ok(bytes) = fs::read(path)
        {
            candidate.checksum = Some(format!("{:x}", Md5::digest(bytes)));
        }
    }
    core.collections.add_entries(folder_id, candidates)
}

/// 从收藏夹移除单个条目。
pub fn remove_collection_entry(folder_id: &str, entry_id: &str, core: &Core) -> CommandResult<()> {
    core.collections.remove_entry(folder_id, entry_id)
}

/// 让指定收藏夹开始参与 `collection.db` 写回。
pub fn enable_collection_stable_sync(folder_id: &str, core: &Core) -> CommandResult<()> {
    core.collections.enable_stable_sync(folder_id)
}

/// 把参与 stable 同步的收藏夹写回 `collection.db`（不含进程检查，
/// 调用方自行判断是否延期）。磁盘指纹与内存指纹不一致（外部已修改）时
/// 报 `COLLECTION_CONFLICT`；落盘流程：写临时文件 → 旧库改名 `.db.bak` →
/// 原子替换，任一步失败回滚备份。成功后清除待写回标记与待落库的删除名单。
pub(super) fn write_stable_db(core: &Core) -> CommandResult<CollectionWriteResult> {
    let path = stable_path(core)?;
    core.collections.update(|file| {
        let current = if path.is_file() {
            file_fingerprint(&path)?
        } else {
            String::new()
        };
        if file.stable_fingerprint.as_deref().unwrap_or("") != current {
            return Err(CommandError::new(
                "COLLECTION_CONFLICT",
                "游戏收藏夹已在 OPP 外被修改，请先刷新后再写回",
            ));
        }
        let (db, skipped_entries) = stable_db_for_write(file);
        let bytes = encode_stable_db(&db)?;
        let temporary = path.with_extension("db.tmp");
        fs::write(&temporary, bytes)?;
        let backup = if path.exists() {
            let backup = path.with_extension("db.bak");
            if backup.exists() {
                fs::remove_file(&backup)?;
            }
            fs::rename(&path, &backup)?;
            Some(backup)
        } else {
            None
        };
        if let Err(error) = fs::rename(&temporary, &path) {
            if let Some(backup) = &backup {
                let _ = fs::rename(backup, &path);
            }
            return Err(CommandError::from(error));
        }
        file.stable_fingerprint = Some(file_fingerprint(&path)?);
        file.refreshed_at = Some(Utc::now().to_rfc3339());
        for folder in &mut file.folders {
            if folder.participates_in_stable() {
                folder.pending_write = false;
            }
        }
        // 删除已随本次写回落进 collection.db，不再需要跳过合并。
        file.pending_stable_deletions.clear();
        Ok(CollectionWriteResult {
            written_folders: db.folders.len(),
            skipped_entries,
            backup_path: backup.map(|value| value.display().to_string()),
        })
    })
}

/// 安全备份并移走 `<stable_root>/osu!.db`（备份为 `osu!.db.opp-bak`），
/// 迫使 osu!stable 下次启动时执行一次完整全量 `Songs/` 重建扫描，避免程序直接解压的
/// 新曲包目录出现「扫入 folderCount 但不入 beatmapCount 导致收藏夹判空」（缺陷 B）。
/// 已有备份时先把它轮转为带时间戳的名字再落新备份——上次备份绝不覆盖，
/// 重建出错时用户仍可回到任意一次重建前的 osu!.db。
/// 仅在本次确有新曲包解压进 `Songs/` 且游戏未运行时调用；不影响分数库 `scores.db`。
pub(super) fn stage_osu_db_for_rebuild(stable_root: &Path) -> CommandResult<bool> {
    let db_path = stable_root.join("osu!.db");
    if !db_path.is_file() {
        return Ok(false);
    }
    let backup_path = stable_root.join("osu!.db.opp-bak");
    if backup_path.exists() {
        let stamp = Utc::now().format("%Y%m%d-%H%M%S");
        let mut rotated = stable_root.join(format!("osu!.db.opp-bak-{stamp}"));
        let mut ordinal = 0u32;
        while rotated.exists() {
            ordinal += 1;
            rotated = stable_root.join(format!("osu!.db.opp-bak-{stamp}-{ordinal}"));
        }
        fs::rename(&backup_path, &rotated)?;
    }
    fs::rename(&db_path, &backup_path)?;
    Ok(true)
}

/// 把参与 stable 同步的收藏夹写回 `collection.db`。
/// 前置校验：收藏夹长任务未被取消、stable 进程已停止；其余逻辑见
/// `write_stable_for_download`。
/// - `rebuild_osu_db`：本次新解压曲包进 `Songs/` 后置为 `true`，备份移走 `osu!.db` 触发全量入库；
/// - `launch_stable`：写回完成后自动启动 osu!stable 完成入库与加载。
pub fn write_stable_collections(
    core: &Core,
    rebuild_osu_db: bool,
    launch_stable: bool,
) -> CommandResult<CollectionWriteResult> {
    ensure_collection_task_active(core)?;
    write_stable_for_download(core, rebuild_osu_db, launch_stable)
}

/// 下载/导入流程使用的写回入口：跳过长任务取消标志的前置检查
/// （该流程自带取消标志），其余与 `write_stable_collections` 一致。
pub(crate) fn write_stable_for_download(
    core: &Core,
    rebuild_osu_db: bool,
    launch_stable: bool,
) -> CommandResult<CollectionWriteResult> {
    let mut span =
        logger_global().map(|logger| logger.operation("collections", "write_stable_collections"));
    if !stable_stopped() {
        return Err(CommandError::new(
            "GAME_RUNNING",
            "请关闭 osu!stable 后再写回收藏夹",
        ));
    }
    let path = stable_path(core)?;
    let stable_root = path.parent().map(Path::to_path_buf);
    let result = write_stable_db(core)?;

    let mut rebuilt = false;
    if let Some(root) = stable_root.as_deref() {
        if rebuild_osu_db {
            core.collections.update(|file| {
                file.pending_stable_rebuilds.insert(root.to_path_buf());
                Ok(())
            })?;
        }
        if core
            .collections
            .value
            .lock()?
            .pending_stable_rebuilds
            .contains(root)
        {
            rebuilt = core.collections.update(|file| {
                if !file.pending_stable_rebuilds.contains(root) {
                    return Ok(false);
                }
                if !stable_stopped() {
                    return Err(CommandError::new(
                        "GAME_RUNNING",
                        "请关闭 osu!stable 后再重建索引",
                    ));
                }
                let rebuilt = stage_osu_db_for_rebuild(root)?;
                file.pending_stable_rebuilds.remove(root);
                Ok(rebuilt)
            })?;
        }
    }

    let mut launched = false;
    if launch_stable {
        match launch_game(LocalClient::Stable, core) {
            Ok(_) => launched = true,
            Err(error) => {
                if let Some(ref s) = span {
                    s.warn(
                        format!("写回成功但自动启动 osu!stable 失败：{error}"),
                        Some(serde_json::json!({ "code": error.code })),
                    );
                }
            }
        }
    }

    if let Some(ref mut s) = span {
        s.finish_ok(Some(serde_json::json!({
            "written_folders": result.written_folders,
            "skipped_entries": result.skipped_entries,
            "rebuilt_osu_db": rebuilt,
            "launched_stable": launched,
        })));
    }
    Ok(result)
}

/// 写出 lazer 设置导向需要的三个文件：`collection.db` 与两个空 cfg。
///
/// lazer 用「目录里有没有配置文件」判断这是不是一个 osu! 安装目录；社区实现
/// 分别用过 `osu!.import.cfg` 与 `osu!.user.cfg`，两个都写，覆盖两种检查。
pub(super) fn write_lazer_import_files(db: &StableDb, target: &Path) -> CommandResult<()> {
    fs::File::create_new(target.join("collection.db"))?.write_all(&encode_stable_db(db)?)?;
    fs::File::create_new(target.join("osu!.import.cfg"))?;
    fs::File::create_new(target.join("osu!.user.cfg"))?;
    Ok(())
}

/// 校验并归一化导出目录：空值或真实 osu! 游戏安装目录均直接拒绝，防止覆盖游戏本体数据。
pub(super) fn resolve_lazer_export_dir(directory: &str) -> CommandResult<PathBuf> {
    let trimmed = directory.trim();
    if trimmed.is_empty() {
        return Err(CommandError::new("INVALID_DIRECTORY", "请选择一个导出目录"));
    }
    let path = PathBuf::from(trimmed);
    if path.join("osu!.exe").is_file() || path.join("client.realm").is_file() {
        return Err(CommandError::new(
            "INVALID_DIRECTORY",
            "请在 osu! 安装目录之外选择导出位置。",
        ));
    }
    Ok(path)
}

/// 只保留 `folder_ids` 指定的收藏夹，构造待导出的 `StableDb` 并取出全部校验和。
///
/// 导出给 lazer 生成的是独立离线导入包，不触碰 osu!stable 的同步状态，因此按用户
/// 显式勾选的 `folder_ids` 原样写入，不因 `stable_sync == false`（赛事图池）或
/// `source == Lazer`（跨机打包迁移）而静默丢弃收藏夹。
pub(super) fn selected_stable_db(
    file: &super::service::CollectionFile,
    folder_ids: &[String],
) -> (StableDb, usize, BTreeSet<String>) {
    let wanted = folder_ids
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    let (db, skipped_entries) = folders_to_stable_db(
        file.stable_version.unwrap_or(20200101),
        file.folders
            .iter()
            .filter(|folder| wanted.contains(folder.id.as_str())),
    );
    let checksums = db
        .folders
        .iter()
        .flat_map(|collection| collection.checksums.iter().cloned())
        .collect::<BTreeSet<_>>();
    (db, skipped_entries, checksums)
}

/// 递归复制谱面集目录内容，保留原始文件名与相对布局。
pub(super) fn copy_directory(source: &Path, target: &Path) -> CommandResult<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_directory(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}

/// 从内部状态构造待写回 osu!stable 的 `StableDb`：仅包含参与 Stable 同步的文件夹，
/// 空校验和的条目跳过并计数，版本号沿用解析值。
pub(super) fn stable_db_for_write(file: &super::service::CollectionFile) -> (StableDb, usize) {
    folders_to_stable_db(
        file.stable_version.unwrap_or(20200101),
        file.folders
            .iter()
            .filter(|folder| folder.participates_in_stable()),
    )
}

/// 将指定收藏夹集合编码为 `StableDb`：空校验和的条目跳过并计数；
/// 同名文件夹合并为单个收藏夹（osu! 按名称索引收藏夹，collection.db 中出现
/// 重复名称时游戏会在该条目处中断加载，此项及其后的收藏夹全部丢失；
/// 合并时成员按校验和取并集，保留首次出现顺序）。
fn folders_to_stable_db<'a>(
    version: i32,
    folders: impl Iterator<Item = &'a CollectionFolder>,
) -> (StableDb, usize) {
    let mut skipped_entries = 0usize;
    let mut merged: Vec<(StableCollection, HashSet<String>)> = Vec::new();
    let mut index_by_name: HashMap<&str, usize> = HashMap::new();
    for folder in folders {
        let index = *index_by_name
            .entry(folder.name.as_str())
            .or_insert_with(|| {
                merged.push((
                    StableCollection {
                        name: folder.name.clone(),
                        checksums: Vec::new(),
                    },
                    HashSet::new(),
                ));
                merged.len() - 1
            });
        let (collection, seen) = &mut merged[index];
        for entry in &folder.entries {
            match entry
                .checksum
                .as_deref()
                .filter(|checksum| !checksum.is_empty())
            {
                Some(checksum) => {
                    if seen.insert(checksum.to_string()) {
                        collection.checksums.push(checksum.to_string());
                    }
                }
                None => skipped_entries += 1,
            }
        }
    }
    let folders = merged
        .into_iter()
        .map(|(collection, _)| collection)
        .collect::<Vec<_>>();
    let db = StableDb { version, folders };
    (db, skipped_entries)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::features::collections::service::CollectionFile;

    fn sample_db(version: i32, folders: &[(&str, &[&str])]) -> StableDb {
        StableDb {
            version,
            folders: folders
                .iter()
                .map(|(name, checksums)| StableCollection {
                    name: (*name).to_string(),
                    checksums: checksums.iter().map(|value| (*value).to_string()).collect(),
                })
                .collect(),
        }
    }

    fn folder(
        name: &str,
        source: CollectionSource,
        stable_sync: bool,
        pending_write: bool,
        checksums: &[&str],
    ) -> CollectionFolder {
        let now = Utc::now().to_rfc3339();
        CollectionFolder {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            creator: "测试".into(),
            created_at: now.clone(),
            updated_at: now,
            source,
            read_only: false,
            pending_write,
            stable_sync,
            pool: None,
            entries: checksums
                .iter()
                .map(|checksum| CollectionEntry {
                    id: Uuid::new_v4().to_string(),
                    checksum: Some((*checksum).to_ascii_lowercase()),
                    beatmap_id: None,
                    beatmapset_id: None,
                    ruleset: None,
                    difficulty_name: "D".into(),
                    title: "T".into(),
                    artist: String::new(),
                    creator: String::new(),
                    resolved: false,
                })
                .collect(),
            external_id: None,
            external_fingerprint: None,
            last_read_at: None,
            backup_path: None,
            backup_fingerprint: None,
            backup_confirmed_at: None,
        }
    }

    fn names(items: &[CollectionRefreshItem]) -> Vec<&str> {
        items.iter().map(|item| item.name.as_str()).collect()
    }

    fn pair(index: usize) -> Option<StablePair> {
        Some(StablePair {
            folder_index: index,
            renamed: false,
        })
    }

    fn write_db(path: &Path, db: &StableDb) {
        fs::write(path, encode_stable_db(db).unwrap()).unwrap();
    }

    fn core_with_stable_root(app: &Path, root: &Path) -> Core {
        fs::create_dir_all(root.join("Songs")).unwrap();
        let core = Core::new(app).unwrap();
        core.local_analysis
            .set_source(LocalClient::Stable, root)
            .unwrap();
        core
    }

    #[test]
    fn binary_format_roundtrips_and_rejects_corrupt_input() {
        let mut bytes = Vec::new();
        for value in [0usize, 0x7f, 0x80, 100_000] {
            push_uleb(value, &mut bytes);
        }
        let mut offset = 0;
        for value in [0usize, 0x7f, 0x80, 100_000] {
            assert_eq!(read_uleb(&bytes, &mut offset).unwrap(), value);
        }
        assert!(read_uleb(&[], &mut 0).is_err());
        assert!(read_uleb(&[0xff; 9], &mut 0).is_err());

        let db = sample_db(20200101, &[("Fav", &["aa", "", "BB"]), ("空", &[])]);
        let parsed = parse_stable_db(&encode_stable_db(&db).unwrap()).unwrap();
        assert_eq!(parsed.version, 20200101);
        assert_eq!(parsed.folders.len(), 2);
        assert_eq!(parsed.folders[0].name, "Fav");
        assert_eq!(
            parsed.folders[0].checksums,
            vec!["aa".to_string(), String::new(), "BB".to_string()]
        );
        assert!(parsed.folders[1].checksums.is_empty());

        let mut oversized = 0i32.to_le_bytes().to_vec();
        oversized.extend_from_slice(&20_000i32.to_le_bytes());
        assert!(parse_stable_db(&oversized).is_err());
        assert!(parse_stable_db(&[1]).is_err());
    }

    #[test]
    fn entry_helpers_preserve_previous_and_lowercase_checksums() {
        let previous = CollectionEntry {
            id: "keep".into(),
            checksum: Some("OLD".into()),
            beatmap_id: Some(9),
            beatmapset_id: Some(8),
            ruleset: Some("osu".into()),
            difficulty_name: "Old".into(),
            title: "Old Title".into(),
            artist: "A".into(),
            creator: "C".into(),
            resolved: true,
        };
        let preserved = stable_collection_entry("new".into(), None, Some(&previous));
        assert_eq!(preserved.id, "keep");
        assert_eq!(preserved.checksum.as_deref(), Some("new"));
        assert_eq!(preserved.beatmap_id, Some(9));
        assert!(preserved.resolved);

        let placeholder = stable_collection_entry("X".into(), None, None);
        assert!(!placeholder.resolved);
        assert_eq!(placeholder.checksum.as_deref(), Some("x"));
        assert_eq!(placeholder.title, "未解析谱面");

        let mut empty = placeholder.clone();
        empty.checksum = Some(String::new());
        let sums = entry_checksum_set(&[preserved, placeholder, empty]);
        assert_eq!(sums, BTreeSet::from(["new".to_string(), "x".to_string()]));
    }

    #[test]
    fn pairing_claims_names_in_order_and_write_merges_duplicates() {
        let db = sample_db(1, &[("A", &["1"]), ("A", &["2"]), ("B", &[])]);
        let folders = vec![
            folder("A", CollectionSource::Stable, true, false, &[]),
            folder("B", CollectionSource::Opp, true, true, &[]),
            folder("A", CollectionSource::Stable, true, false, &[]),
        ];
        let (pairs, unmatched) = pair_stable_folders(&db, &folders);
        assert_eq!(pairs, vec![pair(0), pair(2), pair(1)]);
        assert!(unmatched.is_empty());

        let file = CollectionFile {
            folders: vec![
                folder("Dup", CollectionSource::Opp, true, true, &["aa", "bb"]),
                folder("Dup", CollectionSource::Opp, true, true, &["bb", "", "cc"]),
            ],
            ..CollectionFile::default()
        };
        let (db, skipped) = stable_db_for_write(&file);
        assert_eq!(skipped, 1);
        assert_eq!(db.version, 20200101);
        assert_eq!(db.folders.len(), 1);
        assert_eq!(
            db.folders[0].checksums,
            vec!["aa".to_string(), "bb".to_string(), "cc".to_string()]
        );
    }

    #[test]
    fn export_selection_respects_explicit_folder_ids() {
        let keep = folder("Keep", CollectionSource::Opp, false, false, &["aa"]);
        let keep_id = keep.id.clone();
        let file = CollectionFile {
            folders: vec![
                keep,
                folder("Skip", CollectionSource::Opp, false, false, &["bb"]),
            ],
            ..CollectionFile::default()
        };
        let (db, skipped_entries, checksums) = selected_stable_db(&file, &[keep_id]);
        assert_eq!(db.folders.len(), 1);
        assert_eq!(db.folders[0].name, "Keep");
        assert_eq!(skipped_entries, 0);
        assert_eq!(checksums, BTreeSet::from(["aa".to_string()]));
    }

    #[test]
    fn lazer_export_directory_must_be_outside_game_installs() {
        assert!(resolve_lazer_export_dir("   ").is_err());
        let game_dir = tempfile::tempdir().unwrap();
        fs::write(game_dir.path().join("osu!.exe"), b"").unwrap();
        assert!(resolve_lazer_export_dir(game_dir.path().to_str().unwrap()).is_err());
        let clean = tempfile::tempdir().unwrap();
        let resolved = resolve_lazer_export_dir(clean.path().to_str().unwrap()).unwrap();
        assert_eq!(resolved, clean.path().to_path_buf());
    }

    #[test]
    fn preview_classifies_game_side_changes_and_skips_pending_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("collection.db");
        let service = Arc::new(CollectionService::new(dir.path()).unwrap());
        write_db(
            &db_path,
            &sample_db(
                20200101,
                &[("Shared", &["aa"]), ("FromGame", &[]), ("Del", &[])],
            ),
        );
        service
            .update(|file| {
                file.folders = vec![
                    folder("Shared", CollectionSource::Opp, true, true, &["aa", "bb"]),
                    folder("Gone", CollectionSource::Stable, true, false, &["xx"]),
                    folder("Draft", CollectionSource::Opp, true, true, &[]),
                ];
                file.pending_stable_deletions = vec!["Del".into()];
                Ok(())
            })
            .unwrap();

        let preview = preview_stable_refresh(&db_path, &service).unwrap();
        assert!(preview.has_changes);
        assert_eq!(names(&preview.additions), vec!["FromGame"]);
        assert_eq!(names(&preview.updates), vec!["Shared"]);
        assert_eq!(names(&preview.removals), vec!["Gone"]);
        assert_eq!(names(&preview.preserved), vec!["Draft"]);
        assert_eq!(preview.updates[0].entries_removed, 1);
        assert!(preview.updates[0].pending_overwrite);
    }

    #[test]
    fn missing_folder_removal_respects_pending_write() {
        let stable = folder("S", CollectionSource::Stable, true, false, &["aa"]);
        let edited_stable = folder("E", CollectionSource::Stable, true, true, &["aa"]);
        let written_opp = folder("W", CollectionSource::Opp, true, false, &["aa"]);
        let edited_opp = folder("O", CollectionSource::Opp, true, true, &["aa"]);
        assert!(missing_folder_is_removal(&stable));
        assert!(missing_folder_is_removal(&written_opp));
        // 带未写回修改的文件夹无论来源一律保留，不得随刷新无提示删除。
        assert!(!missing_folder_is_removal(&edited_stable));
        assert!(!missing_folder_is_removal(&edited_opp));
    }

    #[test]
    fn rename_detection_pairs_by_content_and_preview_stays_quiet() {
        let db = sample_db(1, &[("Old", &["aa", "bb"])]);
        let folders = vec![folder(
            "New",
            CollectionSource::Stable,
            true,
            true,
            &["aa", "bb"],
        )];
        let (pairs, unmatched) = pair_stable_folders(&db, &folders);
        assert_eq!(
            pairs,
            vec![Some(StablePair {
                folder_index: 0,
                renamed: true
            })]
        );
        assert!(unmatched.is_empty());

        // 空集合不参与识别：空 OPP 草稿不会吞掉游戏侧新增的空收藏夹。
        let db = sample_db(1, &[("Empty", &[])]);
        let folders = vec![folder("Draft", CollectionSource::Opp, true, true, &[])];
        let (pairs, unmatched) = pair_stable_folders(&db, &folders);
        assert_eq!(pairs, vec![None]);
        assert_eq!(unmatched, vec![0]);

        // 预览与应用一致：改名为纯 OPP 侧差异，读取不产生任何游戏侧变更项。
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("collection.db");
        let service = Arc::new(CollectionService::new(dir.path()).unwrap());
        write_db(&db_path, &sample_db(20200101, &[("Old", &["aa", "bb"])]));
        service
            .update(|file| {
                file.folders = vec![folder(
                    "New",
                    CollectionSource::Stable,
                    true,
                    true,
                    &["aa", "bb"],
                )];
                Ok(())
            })
            .unwrap();
        let preview = preview_stable_refresh(&db_path, &service).unwrap();
        assert!(!preview.has_changes);
        assert!(preview.additions.is_empty() && preview.updates.is_empty());
        assert!(preview.removals.is_empty() && preview.preserved.is_empty());

        // 内容对不上时不得冒认改名：游戏侧旧名照常导入，本地文件夹提示冲突保留。
        write_db(&db_path, &sample_db(20200101, &[("Old", &["zz"])]));
        let preview = preview_stable_refresh(&db_path, &service).unwrap();
        assert_eq!(names(&preview.additions), vec!["Old"]);
        assert_eq!(names(&preview.preserved), vec!["New"]);
        assert!(preview.removals.is_empty());
    }

    #[test]
    fn refresh_keeps_unwritten_rename_and_pending_conflicts() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        let db_path = root.path().join("collection.db");
        write_db(
            &db_path,
            &sample_db(20200101, &[("FromGame", &["aa", "bb"])]),
        );
        refresh_impl(LocalClient::Stable, &core).unwrap();
        let imported = core
            .collections
            .value
            .lock()
            .unwrap()
            .folders
            .iter()
            .find(|folder| folder.name == "FromGame")
            .cloned()
            .unwrap();
        assert!(!imported.pending_write);
        let entry_ids = imported
            .entries
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();

        // 未写回的重命名：刷新按内容识别配对，本地改名与条目 ID 原样保留，
        // 游戏侧旧名不会被当作新增重新导入。
        core.collections.rename(&imported.id, "Renamed").unwrap();
        refresh_impl(LocalClient::Stable, &core).unwrap();
        {
            let file = core.collections.value.lock().unwrap();
            assert_eq!(file.folders.len(), 1);
            let renamed = &file.folders[0];
            assert_eq!(renamed.name, "Renamed");
            assert_eq!(renamed.id, imported.id);
            assert!(renamed.pending_write);
            assert_eq!(
                renamed
                    .entries
                    .iter()
                    .map(|entry| entry.id.clone())
                    .collect::<Vec<_>>(),
                entry_ids
            );
            assert!(!file.folders.iter().any(|folder| folder.name == "FromGame"));
        }

        // 写回后改名为游戏侧正式名称，不再有待写回差异。
        write_stable_db(&core).unwrap();
        let on_disk = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(
            on_disk
                .folders
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Renamed"]
        );
        let status = get_collection_sync_status(&core).unwrap();
        assert!(status.in_sync && !status.pending_changes && !status.game_changed);

        // 游戏侧缺失且带未写回修改的文件夹：预览提示冲突保留，刷新不删除。
        let edited = folder("Edited", CollectionSource::Stable, true, true, &["ee"]);
        let edited_id = edited.id.clone();
        core.collections
            .update(|file| {
                file.folders.push(edited);
                Ok(())
            })
            .unwrap();
        let preview = preview_collection_refresh(LocalClient::Stable, &core).unwrap();
        assert_eq!(names(&preview.preserved), vec!["Edited"]);
        assert!(preview.removals.is_empty());
        refresh_impl(LocalClient::Stable, &core).unwrap();
        let file = core.collections.value.lock().unwrap();
        assert_eq!(file.folders.len(), 2);
        let kept = file
            .folders
            .iter()
            .find(|folder| folder.id == edited_id)
            .unwrap();
        assert_eq!(kept.name, "Edited");
        assert_eq!(kept.entries.len(), 1);
        assert!(kept.pending_write);
    }

    #[test]
    fn refresh_write_delete_flow_keeps_collection_db_consistent() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        let db_path = root.path().join("collection.db");
        // Windows TEMP can use a short alias such as RUNNER~1. The file does not exist yet.
        let resolved = stable_path(&core).unwrap();
        assert_eq!(resolved.file_name(), db_path.file_name());
        assert_eq!(
            resolved.parent().unwrap().canonicalize().unwrap(),
            root.path().canonicalize().unwrap()
        );

        write_db(
            &db_path,
            &sample_db(20200101, &[("FromGame", &["aa", "bb"])]),
        );
        refresh_impl(LocalClient::Stable, &core).unwrap();
        let snapshot = list_collections(&core).unwrap();
        let stable_source = snapshot
            .sources
            .iter()
            .find(|source| source.client == LocalClient::Stable)
            .unwrap();
        assert!(stable_source.available && !stable_source.read_only);
        let lazer_source = snapshot
            .sources
            .iter()
            .find(|source| source.client == LocalClient::Lazer)
            .unwrap();
        // Availability depends on local discovery, but a lazer mirror must always be read-only.
        assert!(lazer_source.read_only);
        let imported = snapshot
            .folders
            .iter()
            .find(|folder| folder.name == "FromGame")
            .unwrap();
        assert_eq!(imported.source, CollectionSource::Stable);
        assert_eq!(imported.entries.len(), 2);
        assert!(imported.entries.iter().all(|entry| !entry.resolved));

        let created = create_collection("Practice", "OPP", &core).unwrap();
        add_collection_entries(
            &created.id,
            vec![CollectionCandidate {
                beatmap_id: None,
                beatmapset_id: Some(1),
                checksum: Some("CC".into()),
                ruleset: None,
                difficulty_name: "D".into(),
                title: "T".into(),
                artist: String::new(),
                creator: String::new(),
                local_client: None,
                local_resource_id: None,
            }],
            &core,
        )
        .unwrap();

        // 不参与同步的收藏夹仅本地删除，不触碰 collection.db。
        let pool = folder("Pool", CollectionSource::Opp, false, false, &[]);
        let pool_id = pool.id.clone();
        core.collections
            .update(|file| {
                file.folders.push(pool);
                Ok(())
            })
            .unwrap();
        let pool_delete = delete_collection(&pool_id, &core).unwrap();
        assert!(!pool_delete.stable_removed && !pool_delete.deferred);

        // 写回类流程要求本机 osu!stable 已停止；探测不确定时跳过后续断言。
        if !stable_stopped() {
            return;
        }
        let written = write_stable_collections(&core, false, false).unwrap();
        assert_eq!(written.written_folders, 2);
        assert_eq!(written.skipped_entries, 0);
        assert!(written.backup_path.is_some());
        let on_disk = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(on_disk.folders.len(), 2);
        let practice = on_disk
            .folders
            .iter()
            .find(|item| item.name == "Practice")
            .unwrap();
        assert_eq!(practice.checksums, vec!["cc".to_string()]);

        let status = get_collection_sync_status(&core).unwrap();
        assert!(status.available);
        assert!(status.in_sync && !status.pending_changes && !status.game_changed);
        assert_eq!(status.missing_downloadable_count, 1);
        assert_eq!(status.missing_unresolved_count, 2);

        // 游戏侧被外部改写后：报告外部修改，删除按指纹冲突先合并再写回。
        write_db(&db_path, &sample_db(20200101, &[("FromGame", &["zz"])]));
        let status = get_collection_sync_status(&core).unwrap();
        assert!(status.game_changed && !status.in_sync);

        let result = delete_collection(&created.id, &core).unwrap();
        assert_eq!(result.name, "Practice");
        assert!(result.stable_removed && !result.deferred);
        assert_eq!(result.written_folders, 1);
        let on_disk = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(on_disk.folders.len(), 1);
        assert_eq!(on_disk.folders[0].name, "FromGame");
        assert_eq!(on_disk.folders[0].checksums, vec!["zz".to_string()]);
        let file = core.collections.value.lock().unwrap();
        assert!(file.pending_stable_deletions.is_empty());
    }

    #[test]
    fn backups_round_trip_through_restore() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        let db_path = root.path().join("collection.db");
        write_db(&db_path, &sample_db(1, &[("A", &["aa"])]));

        let status = get_collection_backup_status(LocalClient::Stable, &core).unwrap();
        assert_eq!(
            std::path::Path::new(status.target.as_deref().unwrap())
                .canonicalize()
                .unwrap(),
            db_path.canonicalize().unwrap()
        );
        assert!(status.backups.is_empty());
        assert!(status.fingerprint.is_some());

        let created = create_collection_backup(LocalClient::Stable, &core).unwrap();
        let backup = created.latest.clone().unwrap();
        assert_eq!(created.backups.len(), 1);
        assert_eq!(backup, created.backups[0]);

        // 恢复要求客户端进程已停止；探测不确定时跳过恢复部分。
        if !stable_stopped() {
            return;
        }
        write_db(&db_path, &sample_db(2, &[("B", &["bb"])]));
        restore_collection_backup(LocalClient::Stable, &backup, &core).unwrap();
        let restored = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(restored.version, 1);
        assert_eq!(restored.folders[0].name, "A");

        assert_eq!(
            restore_collection_backup(LocalClient::Stable, "missing.bak", &core)
                .unwrap_err()
                .code,
            "BACKUP_NOT_FOUND"
        );
    }

    #[test]
    fn backups_use_configured_directory_and_restore_is_path_constrained() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        let db_path = root.path().join("collection.db");
        write_db(&db_path, &sample_db(1, &[("A", &["aa"])]));
        let custom = app.path().join("custom-backups");
        core.store
            .update_settings(|settings| {
                settings.collection_backup_directory = Some(custom.to_string_lossy().into_owned());
            })
            .unwrap();
        // 创建备份必须落在配置目录中，并能从状态列表里读回。
        let created = create_collection_backup(LocalClient::Stable, &core).unwrap();
        assert_eq!(created.backups.len(), 1);
        let backup = created.latest.clone().unwrap();
        assert!(Path::new(&backup).starts_with(&custom));
        let status = get_collection_backup_status(LocalClient::Stable, &core).unwrap();
        assert_eq!(status.backups, vec![backup.clone()]);

        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("stable-evil.bak");
        fs::write(&outside_file, b"junk").unwrap();
        let misplaced = custom.join("random.bak");
        fs::copy(&backup, &misplaced).unwrap();

        // 恢复要求客户端进程已停止；探测不确定时跳过恢复部分。
        if !stable_stopped() {
            return;
        }
        write_db(&db_path, &sample_db(2, &[("B", &["bb"])]));
        // 目录穿越/任意文件不可作为备份写入：越界路径与名字不符均拒绝。
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &outside_file.to_string_lossy(), &core)
                .unwrap_err()
                .code,
            "BACKUP_PATH_INVALID"
        );
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &misplaced.to_string_lossy(), &core)
                .unwrap_err()
                .code,
            "BACKUP_PATH_INVALID"
        );
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, "missing.bak", &core)
                .unwrap_err()
                .code,
            "BACKUP_NOT_FOUND"
        );
        // 失败的恢复不得改动目标文件。
        let untouched = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(untouched.version, 2);

        restore_collection_backup(LocalClient::Stable, &backup, &core).unwrap();
        let restored = parse_stable_db(&fs::read(&db_path).unwrap()).unwrap();
        assert_eq!(restored.version, 1);
        assert_eq!(restored.folders[0].name, "A");
        // 恢复经临时文件原子替换，不残留临时副本。
        let leftovers = fs::read_dir(root.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!leftovers);
    }

    #[test]
    fn backup_list_only_shows_client_backups_sorted() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        write_db(
            &root.path().join("collection.db"),
            &sample_db(1, &[("A", &["aa"])]),
        );
        let dir = app.path().join("backups");
        fs::create_dir_all(&dir).unwrap();
        core.store
            .update_settings(|settings| {
                settings.collection_backup_directory = Some(dir.to_string_lossy().into_owned());
            })
            .unwrap();
        let write = |name: &str, content: &[u8]| fs::write(dir.join(name), content).unwrap();
        write("lazer-20240101-010203.bak", b"other client");
        write("stable-random.bak", b"unrelated name");
        write("note.txt", b"unrelated file");
        write("stable-20240101-010203.bak", b"old stamp");
        write("stable-1700000000.bak", b"old unix stamp");
        write("stable-20240101-040506-0123456789ab-2.bak", b"ordinal");
        write("stable-20240101-030405-0123456789ab.bak", b"new format");
        // 目录即使名字符合备份格式也不算备份。
        fs::create_dir(dir.join("stable-20240101-050607.bak")).unwrap();

        let status = get_collection_backup_status(LocalClient::Stable, &core).unwrap();
        let expected: Vec<String> = [
            "stable-1700000000.bak",
            "stable-20240101-010203.bak",
            "stable-20240101-030405-0123456789ab.bak",
            "stable-20240101-040506-0123456789ab-2.bak",
        ]
        .iter()
        .map(|name| dir.join(name).to_string_lossy().into_owned())
        .collect();
        assert_eq!(status.backups, expected);
        assert_eq!(status.latest.as_deref(), Some(expected[3].as_str()));

        let lazer = get_collection_backup_status(LocalClient::Lazer, &core).unwrap();
        assert_eq!(
            lazer.backups,
            vec![
                dir.join("lazer-20240101-010203.bak")
                    .to_string_lossy()
                    .into_owned()
            ]
        );
    }

    #[test]
    fn create_backup_appends_ordinal_instead_of_overwriting() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        write_db(
            &root.path().join("collection.db"),
            &sample_db(1, &[("A", &["aa"])]),
        );
        let first = create_collection_backup(LocalClient::Stable, &core).unwrap();
        let first_path = first.latest.clone().unwrap();
        let first_bytes = fs::read(&first_path).unwrap();

        let second = create_collection_backup(LocalClient::Stable, &core).unwrap();
        assert_eq!(second.backups.len(), 2);
        // 重名（同一秒同内容）时序号新建：既有备份原样保留，绝不覆盖。
        assert_eq!(fs::read(&first_path).unwrap(), first_bytes);
    }

    #[test]
    fn restore_rejects_bad_content_links_and_other_clients() {
        let app = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let core = core_with_stable_root(app.path(), root.path());
        let db_path = root.path().join("collection.db");
        write_db(&db_path, &sample_db(1, &[("A", &["aa"])]));
        let custom = app.path().join("backups");
        core.store
            .update_settings(|settings| {
                settings.collection_backup_directory = Some(custom.to_string_lossy().into_owned());
            })
            .unwrap();
        let backup = create_collection_backup(LocalClient::Stable, &core)
            .unwrap()
            .latest
            .unwrap();

        // 恢复要求客户端进程已停止；探测不确定时跳过恢复部分。
        if !stable_stopped() {
            return;
        }
        // 新格式名字嵌有内容指纹：备份内容被改写后必须拒绝，目标保持不动。
        fs::write(&backup, b"tampered").unwrap();
        write_db(&db_path, &sample_db(2, &[("B", &["bb"])]));
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &backup, &core)
                .unwrap_err()
                .code,
            "BACKUP_FINGERPRINT_MISMATCH"
        );
        assert_eq!(
            parse_stable_db(&fs::read(&db_path).unwrap())
                .unwrap()
                .version,
            2
        );

        // 旧格式名字没有指纹段：内容损坏由数据校验拦下，有效数据照常恢复。
        let legacy = custom.join("stable-20240101-090909.bak");
        fs::write(&legacy, b"junk").unwrap();
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &legacy.to_string_lossy(), &core)
                .unwrap_err()
                .code,
            "BACKUP_CONTENT_INVALID"
        );
        fs::write(
            &legacy,
            encode_stable_db(&sample_db(1, &[("A", &["aa"])])).unwrap(),
        )
        .unwrap();
        restore_collection_backup(LocalClient::Stable, &legacy.to_string_lossy(), &core).unwrap();
        assert_eq!(
            parse_stable_db(&fs::read(&db_path).unwrap())
                .unwrap()
                .version,
            1
        );

        // 其他客户端命名的备份不得写入 stable 数据。
        let other_client = custom.join("lazer-20240101-121212.bak");
        fs::write(
            &other_client,
            encode_stable_db(&sample_db(1, &[("A", &["aa"])])).unwrap(),
        )
        .unwrap();
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &other_client.to_string_lossy(), &core)
                .unwrap_err()
                .code,
            "BACKUP_PATH_INVALID"
        );

        // 目录不是真实普通文件。
        let as_dir = custom.join("stable-20240101-111111.bak");
        fs::create_dir_all(&as_dir).unwrap();
        assert_eq!(
            restore_collection_backup(LocalClient::Stable, &as_dir.to_string_lossy(), &core)
                .unwrap_err()
                .code,
            "BACKUP_NOT_FOUND"
        );

        // 符号链接即使指向目录内备份也拒绝（无权限建链的平台跳过）。
        #[cfg(unix)]
        {
            let link = custom.join("stable-20240101-101010.bak");
            std::os::unix::fs::symlink(&backup, &link).unwrap();
            assert_eq!(
                restore_collection_backup(LocalClient::Stable, &link.to_string_lossy(), &core)
                    .unwrap_err()
                    .code,
                "BACKUP_NOT_FOUND"
            );
        }
    }

    #[test]
    fn osu_db_backup_rotation_never_overwrites_previous() {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("osu!.db");
        fs::write(&db, b"first").unwrap();
        assert!(stage_osu_db_for_rebuild(root.path()).unwrap());
        assert!(!db.exists());
        let backup = root.path().join("osu!.db.opp-bak");
        assert_eq!(fs::read(&backup).unwrap(), b"first");

        fs::write(&db, b"second").unwrap();
        assert!(stage_osu_db_for_rebuild(root.path()).unwrap());
        // 最新备份覆盖主备份位，但上一次备份被轮转保留而不是被覆盖。
        assert_eq!(fs::read(&backup).unwrap(), b"second");
        let rotated = fs::read_dir(root.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| name.starts_with("osu!.db.opp-bak-"))
            .unwrap();
        assert_eq!(fs::read(root.path().join(rotated)).unwrap(), b"first");

        assert!(!stage_osu_db_for_rebuild(root.path()).unwrap());
    }
}
