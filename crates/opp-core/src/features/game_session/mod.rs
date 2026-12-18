//! 游戏会话：无界面的启动目标解析、客户端启动、曲包打开（stable 走
//! beatmap_import，lazer 校验安装身份后带参启动）、媒体根目录与回放查找。
//!
//! 文件系统扫描与进程查询都是阻塞操作，调用方应放入阻塞线程执行。
mod models;
pub use models::*;
mod replay_files;
pub use replay_files::{read_replay, replay_ruleset};

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

#[cfg(windows)]
use std::{collections::HashSet, os::windows::process::CommandExt};

// Windows 进程创建标志（0x08000000 = CREATE_NO_WINDOW）：启动游戏与曲包子
// 命令时避免弹出多余控制台窗口。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

use chrono::Utc;

use crate::{
    Core,
    error::{CommandError, CommandResult},
    features::{
        beatmap_import,
        local_analysis::{LocalClient, sources::launch_path},
    },
};

use crate::infrastructure::logging::{finish_span, global};
use crate::infrastructure::platform::{ProcessState, game_process_state};

/// 可执行文件路径相等判断；Windows 文件系统大小写不敏感，故忽略大小写。
#[cfg(windows)]
fn same_executable(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

/// 判断客户端当前是否正在运行。进程探测统一交给
/// `platform::game_process_state`（Windows 按安装产物归属同名镜像，Linux 按
/// `/proc` 匹配真实进程），只有确认在运行才返回 `true`；`executable` 仅为
/// 保留旧接口签名而存在，不参与判定。
pub fn client_running(client: LocalClient, executable: &Path) -> bool {
    let _ = executable;
    game_process_state(&client.to_string()) == ProcessState::Running
}

/// 收集 Windows 注册表卸载项中所有 lazer 的安装位置。`opp-core` 的
/// `lazer_install_candidates()` 只返回第一个名称匹配的 osu! 卸载项，而
/// stable 的注册表名称也匹配；两者同时安装时可能拿到 stable 的目录。
#[cfg(windows)]
fn registered_lazer_install_locations() -> Vec<PathBuf> {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    };

    const KEYS: [&str; 2] = [
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    let mut locations = Vec::new();
    let mut push = |location: PathBuf| {
        if !locations
            .iter()
            .any(|known: &PathBuf| same_executable(known, &location))
        {
            locations.push(location);
        }
    };
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let hive = RegKey::predef(hive);
        for key_name in KEYS {
            let Ok(uninstall) = hive.open_subkey(key_name) else {
                continue;
            };
            for subkey_name in uninstall.enum_keys().flatten() {
                let Ok(subkey) = uninstall.open_subkey(subkey_name) else {
                    continue;
                };
                let Ok(display_name) = subkey.get_value::<String, _>("DisplayName") else {
                    continue;
                };
                let display_name = display_name.to_ascii_lowercase();
                if !display_name.contains("osu") || !display_name.contains("lazer") {
                    continue;
                }
                if let Ok(location) = subkey.get_value::<String, _>("InstallLocation")
                    && !location.trim().is_empty()
                {
                    push(PathBuf::from(location.trim().trim_matches('"')));
                    continue;
                }
                if let Ok(uninstall) = subkey.get_value::<String, _>("UninstallString")
                    && let Some(directory) = uninstall_executable_directory(&uninstall)
                {
                    push(directory);
                }
            }
        }
    }
    locations
}

/// 从卸载命令中取出可执行文件所在目录，例如
/// `"D:\osu!\Update.exe" --uninstall` → `D:\osu!`。
#[cfg(windows)]
fn uninstall_executable_directory(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    let executable = if let Some(rest) = value.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        value.split_whitespace().next()?
    };
    Path::new(executable).parent().map(Path::to_path_buf)
}

/// 解析客户端安装根与可执行文件。可执行文件一律经 `local_analysis::sources`
/// 的 `launch_path` 校验客户端身份（lazer 目录必须具有真正的 lazer 安装
/// 特征），绝不回退到另一端；lazer 的安装根若被 stable 的注册表项抢占，则
/// 继续尝试数据根、平台候选目录与完整的 lazer 卸载项。成功返回（根, exe）。
pub fn resolve_client_install(core: &Core, client: LocalClient) -> Option<(PathBuf, PathBuf)> {
    #[cfg(not(windows))]
    {
        let _ = core;
        launch_path(client, None).map(|executable| (PathBuf::new(), executable))
    }
    #[cfg(windows)]
    {
        let source = core.local_analysis.source_status(client).ok();
        if client == LocalClient::Stable {
            let root = PathBuf::from(source?.install_root?);
            let executable = launch_path(client, Some(&root))?;
            return Some((root, executable));
        }

        let mut roots = Vec::new();
        if let Some(source) = source {
            roots.extend(source.install_root.into_iter().map(PathBuf::from));
            roots.extend(source.data_root.into_iter().map(PathBuf::from));
        }
        roots.extend(crate::infrastructure::platform::lazer_install_candidates());
        let mut seen = HashSet::new();
        let mut first_match = |roots: Vec<PathBuf>| {
            roots.into_iter().find_map(|root| {
                let key = root.to_string_lossy().to_ascii_lowercase();
                if !seen.insert(key) {
                    return None;
                }
                launch_path(client, Some(&root)).map(|executable| (root, executable))
            })
        };
        if let Some(found) = first_match(roots) {
            return Some(found);
        }
        first_match(registered_lazer_install_locations())
    }
}

/// 解析要启动/识别的客户端可执行文件与工作目录；解析不到有效安装时报
/// `GAME_NOT_FOUND`。
pub fn launch_target(core: &Core, client: LocalClient) -> CommandResult<LaunchTarget> {
    #[cfg(windows)]
    {
        let (root, exe) = resolve_client_install(core, client).ok_or_else(|| {
            CommandError::new(
                "GAME_NOT_FOUND",
                format!("未找到 osu! {client} 的有效安装目录或可执行文件"),
            )
        })?;
        Ok(LaunchTarget {
            exe,
            working_dir: Some(root),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = core;
        let exe = launch_path(client, None).ok_or_else(|| {
            CommandError::new("GAME_NOT_FOUND", format!("未找到 osu! {client} 启动命令"))
        })?;
        Ok(LaunchTarget {
            exe,
            working_dir: None,
        })
    }
}

/// 启动客户端：已在运行时返回 `GAME_ALREADY_RUNNING`，启动失败返回
/// `GAME_START_FAILED`。成功返回启动目标（含可执行文件路径）。
pub fn launch_game(client: LocalClient, core: &Core) -> CommandResult<LaunchTarget> {
    let target = launch_target(core, client)?;
    if client_running(client, &target.exe) {
        return Err(CommandError::new("GAME_ALREADY_RUNNING", "osu! 已经在运行"));
    }
    let span = global().map(|log| log.operation("game_session", "launch_game"));
    let mut launch = Command::new(&target.exe);
    if let Some(dir) = &target.working_dir {
        launch.current_dir(dir);
    }
    #[cfg(windows)]
    launch.creation_flags(CREATE_NO_WINDOW);
    let launched = launch
        .spawn()
        .map_err(|e| CommandError::new("GAME_START_FAILED", format!("无法启动 osu!：{e}")));
    if let Some(span) = &span {
        span.io("launch_client", &launched);
    }
    launched?;
    Ok(target)
}

/// 构造 lazer 的谱面跳转 URI（`osu://b/<beatmap_id>`），ID 必须为正整数；
/// 除该固定格式外不接受任何其他 URI。
pub fn lazer_beatmap_uri(beatmap_id: i32) -> CommandResult<String> {
    if beatmap_id <= 0 {
        return Err(CommandError::new(
            "INVALID_BEATMAP_ID",
            "谱面 ID 必须为正整数",
        ));
    }
    Ok(format!("osu://b/{beatmap_id}"))
}

/// 把 `osu://b/<id>` 作为启动参数直接传给 lazer，不依赖系统 `osu://` 协议注册。
pub fn open_lazer_beatmap(beatmap_id: i32, core: &Core) -> CommandResult<()> {
    let span = global().map(|log| log.operation("game_session", "open_lazer_beatmap"));
    let result = (|| {
        let uri = lazer_beatmap_uri(beatmap_id)?;
        let target = launch_target(core, LocalClient::Lazer)?;
        let mut launch = Command::new(&target.exe);
        launch.arg(uri);
        if let Some(dir) = target.working_dir {
            launch.current_dir(dir);
        }
        #[cfg(windows)]
        launch.creation_flags(CREATE_NO_WINDOW);
        let launched = launch.spawn().map_err(|e| {
            CommandError::new(
                "GAME_START_FAILED",
                format!("无法打开 lazer，请检查安装路径：{e}"),
            )
        });
        if let Some(span) = &span {
            span.io("launch_lazer", &launched);
        }
        launched.map(|_| ())
    })();
    finish_span(span, result)
}

/// 把 `.osz` 曲包交给客户端导入。stable 走确定性路径：直接解压进 Songs
/// （把文件参数塞给 osu! 进程在开机初始化期间会整批丢失并弹系统报错）；
/// lazer 的单实例参数转发可靠，保留逐个启动（间隔 180ms）。
/// 不存在、非 `.osz` 或导入失败者计入失败列表。
/// 阻塞操作（stable 解压、逐个拉起进程），调用方应放入阻塞线程执行。
pub fn open_beatmap_files(
    client: LocalClient,
    archive_paths: &[String],
    cancel: &std::sync::atomic::AtomicBool,
    core: &Core,
) -> CommandResult<BeatmapOpenResult> {
    use std::sync::atomic::Ordering;

    let span = global().map(|log| log.operation("game_session", "open_beatmap_files"));
    let result = (|| {
        if client == LocalClient::Stable {
            let (opened, failures) =
                beatmap_import::import_archives_with_cancel(core, archive_paths, cancel)?;
            return Ok(BeatmapOpenResult {
                opened,
                failed: failures.len(),
                failures,
            });
        }
        let target = launch_target(core, client)?;
        let mut opened = 0usize;
        let mut failures = Vec::new();
        let total = archive_paths.len();
        for (index, value) in archive_paths.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let path = PathBuf::from(value);
            let valid = path.is_file()
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("osz"));
            if !valid {
                failures.push(format!("曲包文件不存在或格式不受支持：{value}"));
                continue;
            }
            let mut launch = Command::new(&target.exe);
            launch.arg(&path);
            if let Some(dir) = &target.working_dir {
                launch.current_dir(dir);
            }
            #[cfg(windows)]
            launch.creation_flags(CREATE_NO_WINDOW);
            let launched = launch.spawn();
            if let Some(span) = &span {
                span.io("launch_beatmap_file", &launched);
            }
            match launched {
                Ok(_) => opened += 1,
                Err(error) => failures.push(format!(
                    "无法使用 {client} 打开 {}：{error}",
                    path.display()
                )),
            }
            if index + 1 < total {
                std::thread::sleep(Duration::from_millis(180));
            }
        }
        Ok(BeatmapOpenResult {
            opened,
            failed: failures.len(),
            failures,
        })
    })();
    finish_span(span, result)
}

/// 汇总客户端的媒体搜索目录：安装根/数据根及其 `files/` 子目录、AppData
/// 下按客户端命名的目录，全部规范化并去重。包含文件系统遍历，调用方应
/// 放入阻塞线程执行。
pub fn media_roots(core: &Core, client: LocalClient) -> CommandResult<Vec<PathBuf>> {
    let source = core.local_analysis.source_status(client)?;
    let mut roots = Vec::new();
    let mut add = |path: PathBuf| {
        if let Ok(path) = path.canonicalize()
            && path.is_dir()
            && !roots.iter().any(|item: &PathBuf| item == &path)
        {
            roots.push(path);
        }
    };
    let add_base = |base: PathBuf, add: &mut dyn FnMut(PathBuf)| {
        // "exports" is lazer's export target (`LegacyExporter` writes every
        // export, including .osr scores, to `<data root>/exports/`) - without
        // it lazer-exported replays are invisible to the picker and rejected
        // by the path gate.
        for name in [
            "Screenshots",
            "screenshots",
            "Replays",
            "replays",
            "exports",
            "Exports",
        ] {
            add(base.join(name));
        }
        let files = base.join("files");
        for name in ["Screenshots", "screenshots", "Replays", "replays"] {
            add(files.join(name));
        }
    };
    for root in source.install_root.into_iter().chain(source.data_root) {
        add_base(PathBuf::from(root), &mut add);
    }
    let app_names = if client == LocalClient::Stable {
        vec!["osu!"]
    } else {
        vec!["osu", "osu!"]
    };
    for env_name in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(app_data) = std::env::var_os(env_name) {
            for name in &app_names {
                add_base(PathBuf::from(&app_data).join(name), &mut add);
            }
        }
    }
    Ok(roots)
}

/// 媒体读取前验证规范化后的路径归属，阻止构造路径越界访问。
pub fn within_root(candidate: &Path, root: &Path) -> bool {
    let candidate = candidate.to_string_lossy().to_ascii_lowercase();
    let root = root.to_string_lossy().to_ascii_lowercase();
    candidate == root
        || candidate.starts_with(&(root.clone() + "\\"))
        || candidate.starts_with(&(root + "/"))
}

/// 剥离 Windows 规范化路径的 `\\?\` / `//?/` 前缀，仅供展示与回传。
pub fn media_path_for_ui(path: &Path) -> String {
    let value = path.display().to_string();
    value
        .strip_prefix("\\\\?\\")
        .or_else(|| value.strip_prefix("//?/"))
        .unwrap_or(&value)
        .to_string()
}

/// 读取回放原始字节。路径门禁：位于媒体目录内，或经文件选择器登记进
/// `extra_allowed` 白名单；其余路径一律拒绝。
pub fn load_game_replay_file(
    client: LocalClient,
    path: &str,
    extra_allowed: &[PathBuf],
    core: &Core,
) -> CommandResult<Vec<u8>> {
    let candidate = PathBuf::from(path)
        .canonicalize()
        .map_err(|error| CommandError::new("REPLAY_NOT_FOUND", error.to_string()))?;
    let selected = extra_allowed.iter().any(|allowed| allowed == &candidate);
    if !selected
        && !media_roots(core, client)?
            .iter()
            .any(|root| within_root(&candidate, root))
    {
        return Err(CommandError::new(
            "REPLAY_PATH_NOT_ALLOWED",
            "请通过文件选择器选择此回放",
        ));
    }
    read_replay(&candidate)
}

/// 解析 `.osr` 头部：跳过 1 字节模式与 4 字节版本后，读取谱面 MD5 与玩家
/// 名两个字符串（0x0b 标记 + ULEB128 长度前缀，0x00 表示空串）。
pub fn parse_replay_metadata(bytes: &[u8]) -> CommandResult<(String, String)> {
    fn read_string(bytes: &[u8], offset: &mut usize) -> CommandResult<String> {
        let marker = *bytes
            .get(*offset)
            .ok_or_else(|| CommandError::new("REPLAY_PARSE_FAILED", "回放文件结构不完整"))?;
        *offset += 1;
        if marker == 0 {
            return Ok(String::new());
        }
        if marker != 0x0b {
            return Err(CommandError::new(
                "REPLAY_PARSE_FAILED",
                "回放文件字符串标记无效",
            ));
        }
        let mut length = 0usize;
        let mut shift = 0;
        loop {
            let byte = *bytes.get(*offset).ok_or_else(|| {
                CommandError::new("REPLAY_PARSE_FAILED", "回放文件长度字段不完整")
            })?;
            *offset += 1;
            length |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > usize::BITS - 7 {
                return Err(CommandError::new(
                    "REPLAY_PARSE_FAILED",
                    "回放文件字符串过长",
                ));
            }
        }
        let end = offset
            .checked_add(length)
            .ok_or_else(|| CommandError::new("REPLAY_PARSE_FAILED", "回放文件长度溢出"))?;
        let value = std::str::from_utf8(
            bytes
                .get(*offset..end)
                .ok_or_else(|| CommandError::new("REPLAY_PARSE_FAILED", "回放文件字符串越界"))?,
        )
        .map_err(|_| CommandError::new("REPLAY_PARSE_FAILED", "回放文件字符串编码无效"))?
        .to_string();
        *offset = end;
        Ok(value)
    }
    if bytes.len() < 5 {
        return Err(CommandError::new("REPLAY_PARSE_FAILED", "回放文件过短"));
    }
    let mut offset = 5;
    let beatmap_hash = read_string(bytes, &mut offset)?;
    let username = read_string(bytes, &mut offset)?;
    Ok((beatmap_hash, username))
}

/// 遍历媒体目录为所有 `.osr` 建立指纹表：键为小写规范化的路径，值取自
/// 文件元数据（大小与修改时间），不读取文件内容。文件系统遍历，调用方
/// 应放入阻塞线程执行。
pub fn replay_snapshot(roots: &[PathBuf]) -> CommandResult<ReplaySnapshot> {
    let mut snapshot = HashMap::new();
    for root in roots {
        for entry in walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
        {
            let path = entry.path();
            if !path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("osr"))
            {
                continue;
            }
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let modified_at_millis = metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
                .map(|value| value.as_millis())
                .unwrap_or_default();
            snapshot.insert(
                path.to_string_lossy().to_ascii_lowercase(),
                ReplayFingerprint {
                    path: path.display().to_string(),
                    size: metadata.len(),
                    modified_at_millis,
                },
            );
        }
    }
    Ok(snapshot)
}

/// 比较前后两份指纹表，返回新增或大小/修改时间发生变化的回放路径（已排序）。
pub fn changed_replay_paths(before: &ReplaySnapshot, current: &ReplaySnapshot) -> Vec<String> {
    let mut paths: Vec<String> = current
        .iter()
        .filter(|(path, fingerprint)| before.get(*path) != Some(*fingerprint))
        .map(|(_, fingerprint)| fingerprint.path.clone())
        .collect();
    paths.sort();
    paths
}

/// 列出客户端媒体库中的回放与截图，按修改时间倒序最多返回 200 项。
/// 文件系统遍历，调用方应放入阻塞线程执行。
pub fn list_game_media(core: &Core, client: LocalClient) -> CommandResult<Vec<GameMediaItem>> {
    let mut items = Vec::new();
    for root in media_roots(core, client)? {
        let entries = fs::read_dir(&root)
            .map_err(|error| CommandError::new("MEDIA_READ_FAILED", error.to_string()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| CommandError::new("MEDIA_READ_FAILED", error.to_string()))?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = if ext == "osr" {
                "replay"
            } else if ["png", "jpg", "jpeg", "webp"].contains(&ext.as_str()) {
                "screenshot"
            } else {
                continue;
            };
            let metadata = fs::metadata(&path)
                .map_err(|e| CommandError::new("MEDIA_READ_FAILED", e.to_string()))?;
            items.push(GameMediaItem {
                client,
                path: media_path_for_ui(&path),
                kind: kind.into(),
                modified_at: metadata
                    .modified()
                    .ok()
                    .map(chrono::DateTime::<Utc>::from)
                    .map(|d| d.to_rfc3339()),
                size: metadata.len(),
            });
        }
    }
    items.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
    items.truncate(200);
    Ok(items)
}

// 路径比较、回放差分与 UI 路径前缀剥离的纯函数单测。
#[cfg(test)]
mod tests {
    use std::{collections::HashMap, path::Path};

    use super::{
        ReplayFingerprint, changed_replay_paths, lazer_beatmap_uri, media_path_for_ui,
        parse_replay_metadata, replay_snapshot, within_root,
    };

    #[test]
    fn exact_difficulty_uri_only_accepts_positive_ids() {
        assert_eq!(lazer_beatmap_uri(12345).unwrap(), "osu://b/12345");
        assert!(lazer_beatmap_uri(0).is_err());
        assert!(lazer_beatmap_uri(-1).is_err());
    }

    #[test]
    fn replay_diff_includes_new_and_modified_files_only() {
        let fingerprint = |path: &str, size, modified_at_millis| ReplayFingerprint {
            path: path.into(),
            size,
            modified_at_millis,
        };
        let before = HashMap::from([
            ("same.osr".into(), fingerprint("same.osr", 10, 1)),
            ("changed.osr".into(), fingerprint("changed.osr", 10, 1)),
        ]);
        let current = HashMap::from([
            ("same.osr".into(), fingerprint("same.osr", 10, 1)),
            ("changed.osr".into(), fingerprint("changed.osr", 20, 2)),
            ("new.osr".into(), fingerprint("new.osr", 30, 3)),
        ]);
        assert_eq!(
            changed_replay_paths(&before, &current),
            vec!["changed.osr", "new.osr"]
        );
    }

    #[test]
    fn media_paths_do_not_expose_windows_extended_prefixes() {
        assert_eq!(
            media_path_for_ui(Path::new(r"\\?\D:\osu!\Screenshots\capture.png")),
            r"D:\osu!\Screenshots\capture.png"
        );
    }

    #[test]
    fn path_gate_allows_only_paths_within_media_roots() {
        let root = Path::new("/games/osu");
        assert!(within_root(Path::new("/games/osu/replays/a.osr"), root));
        assert!(within_root(Path::new("/games/osu"), root));
        assert!(!within_root(Path::new("/games/osu-replays/a.osr"), root));
        assert!(!within_root(Path::new("/games/other/a.osr"), root));
    }

    #[test]
    fn parses_replay_hash_and_username_from_osr_header() {
        let mut bytes = vec![0, 0, 0, 0, 0, 0x0b, 32];
        bytes.extend_from_slice(b"0123456789abcdef0123456789abcdef");
        bytes.extend_from_slice(&[0x0b, 6]);
        bytes.extend_from_slice(b"player");
        let (hash, username) = parse_replay_metadata(&bytes).unwrap();
        assert_eq!(hash, "0123456789abcdef0123456789abcdef");
        assert_eq!(username, "player");
        assert!(parse_replay_metadata(&[0, 0]).is_err());
    }

    #[test]
    fn replay_snapshot_indexes_only_osr_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.osr"), [1, 2, 3]).unwrap();
        std::fs::write(dir.path().join("b.txt"), [4]).unwrap();
        std::fs::write(dir.path().join("c.OSR"), [5, 6]).unwrap();
        let snapshot = replay_snapshot(&[dir.path().to_path_buf()]).unwrap();
        assert_eq!(snapshot.len(), 2);
        assert!(
            snapshot
                .values()
                .all(|fingerprint| fingerprint.path.to_ascii_lowercase().ends_with(".osr"))
        );
    }
}
