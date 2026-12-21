//! osu! stable / lazer 的安装与数据目录探测，以及用户手动覆盖路径
//! （`sources.json`）的持久化管理。
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::infrastructure::{
    lazy_mutex::LazyMutex,
    storage::{atomic_write, read_config},
};
use serde::{Deserialize, Serialize};

use crate::error::{CommandError, CommandResult};

use super::{
    models::{LocalCapabilities, LocalClient, LocalSourceStatus, SourceMode},
    parser::decode_text,
};

/// 数据源解析结果：探测状态加上各资源根目录（不可用时为 `None`）。
#[derive(Debug, Clone)]
pub struct ResolvedSource {
    pub status: LocalSourceStatus,
    /// stable 谱面目录（默认 `Songs`，可被 `BeatmapDirectory` 配置改指他处）。
    pub beatmap_root: Option<PathBuf>,
    /// stable 皮肤目录（安装根下的 `Skins`）。
    pub skin_root: Option<PathBuf>,
    /// lazer `files/` 内容寻址仓库根目录。
    pub repository_root: Option<PathBuf>,
}

/// 客户端数据源探测接口；stable 与 lazer 各提供一个实现。
pub trait LocalSourceAdapter: Send + Sync {
    fn resolve(&self, configured_path: Option<&Path>) -> ResolvedSource;
}

#[derive(Default)]
pub struct StableAdapter;

#[derive(Default)]
pub struct LazerAdapter;

impl LocalSourceAdapter for StableAdapter {
    fn resolve(&self, configured_path: Option<&Path>) -> ResolvedSource {
        resolve_stable(configured_path)
    }
}

impl LocalSourceAdapter for LazerAdapter {
    fn resolve(&self, configured_path: Option<&Path>) -> ResolvedSource {
        resolve_lazer(configured_path)
    }
}

/// 用户手动覆盖路径，按客户端区分，持久化到 `sources.json`。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SourceOverrides {
    stable: Option<PathBuf>,
    lazer: Option<PathBuf>,
}

impl SourceOverrides {
    fn get(&self, client: LocalClient) -> Option<&Path> {
        match client {
            LocalClient::Stable => self.stable.as_deref(),
            LocalClient::Lazer => self.lazer.as_deref(),
        }
    }

    fn set(&mut self, client: LocalClient, path: Option<PathBuf>) {
        match client {
            LocalClient::Stable => self.stable = path,
            LocalClient::Lazer => self.lazer = path,
        }
    }
}

/// 覆盖路径的加载、修改与持久化入口。
pub struct SourceResolver {
    path: PathBuf,
    overrides: LazyMutex<SourceOverrides>,
    stable: StableAdapter,
    lazer: LazerAdapter,
}

impl SourceResolver {
    /// 首次解析时读配置。损坏时只阻止来源操作，原件修复后下次访问自动重试。
    pub fn load(directory: &Path) -> CommandResult<Self> {
        // 用户覆盖路径独立保存；自动发现逻辑始终可在覆盖被重置后重新生效。
        fs::create_dir_all(directory)?;
        let path = directory.join("sources.json");
        let config = path.clone();
        Ok(Self {
            path,
            overrides: LazyMutex::new(move || {
                read_config(
                    &config,
                    "LOCAL_SOURCE_CONFIG_INVALID",
                    "谱库来源配置损坏，请先恢复 sources.json",
                )
            }),
            stable: StableAdapter,
            lazer: LazerAdapter,
        })
    }

    /// 解析指定客户端的数据源：优先应用用户覆盖，其次平台自动探测。
    pub fn resolve(&self, client: LocalClient) -> CommandResult<ResolvedSource> {
        let configured = self.overrides.lock()?.get(client).map(Path::to_owned);
        Ok(self.adapter(client).resolve(configured.as_deref()))
    }

    /// 记录手动选择的目录：先探测校验，确认有效后才原子写入覆盖配置。
    pub fn set_override(
        &self,
        client: LocalClient,
        selected_path: &Path,
    ) -> CommandResult<ResolvedSource> {
        if selected_path.as_os_str().is_empty() {
            return Err(CommandError::new(
                "INVALID_LOCAL_SOURCE",
                "请选择有效的 osu! 文件夹",
            ));
        }

        let canonical = selected_path.canonicalize().map_err(|error| {
            CommandError::new("INVALID_LOCAL_SOURCE", format!("无法访问所选目录：{error}"))
        })?;
        let resolved = self.adapter(client).resolve(Some(&canonical));
        if !resolved.status.valid {
            return Err(CommandError::new(
                "INVALID_LOCAL_SOURCE",
                resolved.status.validation_errors.join("；"),
            ));
        }

        let mut overrides = self.overrides.lock()?;
        let mut next = overrides.clone();
        next.set(client, Some(canonical));
        self.persist(&next)?;
        *overrides = next;
        Ok(resolved)
    }

    /// 清除覆盖配置并持久化，随后返回自动探测结果。
    pub fn reset(&self, client: LocalClient) -> CommandResult<ResolvedSource> {
        let mut overrides = self.overrides.lock()?;
        let mut next = overrides.clone();
        next.set(client, None);
        self.persist(&next)?;
        *overrides = next;
        drop(overrides);
        self.resolve(client)
    }

    fn adapter(&self, client: LocalClient) -> &dyn LocalSourceAdapter {
        match client {
            LocalClient::Stable => &self.stable,
            LocalClient::Lazer => &self.lazer,
        }
    }

    fn persist(&self, overrides: &SourceOverrides) -> CommandResult<()> {
        // 使用临时文件替换覆盖配置，防止系统中断造成 JSON 截断。
        let bytes = serde_json::to_vec_pretty(overrides)?;
        atomic_write(&self.path, &bytes)
    }
}

/// 探测 stable 安装：取手动路径或平台候选位置（注册表 / 常见目录），
/// 允许直接选中 `Songs` 目录并向上回退到安装根，最后校验 `osu!.exe`
/// 或 `Songs` 的存在；带 lazer 布局标记的目录一律不认。
fn resolve_stable(configured_path: Option<&Path>) -> ResolvedSource {
    resolve_stable_with_candidates(
        configured_path,
        if configured_path.is_some() {
            Vec::new()
        } else {
            crate::infrastructure::platform::stable_install_candidates()
        },
    )
}

/// 同 `resolve_stable`，候选位置由调用方注入以便测试。
fn resolve_stable_with_candidates(
    configured_path: Option<&Path>,
    candidates: Vec<PathBuf>,
) -> ResolvedSource {
    // Stable 的 Songs 目录可在配置中改名或改为相对路径，不能假设固定位置。
    let mode = if configured_path.is_some() {
        SourceMode::Override
    } else {
        SourceMode::Auto
    };
    let detected = configured_path.map(Path::to_path_buf).or_else(|| {
        // lazer 安装目录（注册表项同为 "osu!"，%LOCALAPPDATA%/osu! 也是
        // stable 默认位置）不能作为 stable 候选，否则会误判。
        candidates
            .into_iter()
            .find(|path| path.exists() && !looks_like_lazer_install(path))
    });
    let configured_path = configured_path.map(display_path);
    let mut errors = Vec::new();

    let install_root = detected.and_then(|path| {
        let candidate = if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Songs"))
        {
            path.parent().unwrap_or(&path).to_path_buf()
        } else {
            path
        };
        match candidate.canonicalize() {
            Ok(path) => Some(path),
            Err(error) => {
                errors.push(format!("无法访问 stable 目录：{error}"));
                None
            }
        }
    });

    if install_root.is_none() && errors.is_empty() {
        errors.push("未自动检测到 osu!stable，请手动选择安装目录".into());
    }

    let mut beatmap_root = None;
    let mut skin_root = None;
    let mut version = None;
    if let Some(root) = install_root.as_deref() {
        // lazer 安装目录同样包含 osu!.exe，仅凭它无法证明这是 stable。
        if looks_like_lazer_install(root) {
            errors.push(
                "该目录包含 lazer 安装标记（current/、sq.version 或同目录运行时文件），无法识别为 stable".into(),
            );
        } else {
            let has_client = root.join("osu!.exe").is_file() || root.join("Songs").is_dir();
            if !has_client {
                errors.push("该目录不包含 osu!.exe 或 Songs，无法识别为 stable".into());
            } else {
                beatmap_root = resolve_stable_beatmap_directory(root);
                if beatmap_root.as_ref().is_none_or(|path| !path.is_dir()) {
                    errors.push("未找到有效的 stable 谱面目录".into());
                    beatmap_root = None;
                }
                let skins = root.join("Skins");
                if skins.is_dir() {
                    skin_root = Some(skins);
                }
                version = read_stable_version(root);
            }
        }
    }

    ResolvedSource {
        status: LocalSourceStatus {
            client: LocalClient::Stable,
            mode,
            configured_path,
            install_root: install_root.as_deref().map(display_path),
            data_root: install_root.as_deref().map(display_path),
            version,
            valid: errors.is_empty(),
            validation_errors: errors,
            capabilities: LocalCapabilities::for_client(LocalClient::Stable),
            last_scanned_at: None,
        },
        beatmap_root,
        skin_root,
        repository_root: None,
    }
}

/// lazer 探测入口：结合平台层从 `storage.ini` 的 `FullPath` 解析出的数据根。
fn resolve_lazer(configured_path: Option<&Path>) -> ResolvedSource {
    resolve_lazer_with_ini(
        configured_path,
        crate::infrastructure::platform::resolve_lazer_data_root(),
    )
}

/// `ini_data_root` 为 `storage.ini` 的 `FullPath` 解析结果（无 ini 时为默认
/// 数据根）：仅在自动检测（未手动选择目录）时生效，只要 ini 存在就无条件
/// 作为数据根。手动选择优先于自动检测；仅当手动选择的是安装目录时，数据
/// 根仍走自动检测。
fn resolve_lazer_with_ini(
    configured_path: Option<&Path>,
    ini_data_root: Option<PathBuf>,
) -> ResolvedSource {
    resolve_lazer_with_candidates(
        configured_path,
        ini_data_root,
        crate::infrastructure::platform::lazer_install_candidates(),
    )
}

/// 同 `resolve_lazer`，数据根与安装候选由调用方注入以便测试。
fn resolve_lazer_with_candidates(
    configured_path: Option<&Path>,
    ini_data_root: Option<PathBuf>,
    install_candidates: Vec<PathBuf>,
) -> ResolvedSource {
    // lazer 的数据根目录与安装目录不同；优先识别含 client.realm 的数据根目录。
    let mode = if configured_path.is_some() {
        SourceMode::Override
    } else {
        SourceMode::Auto
    };
    let registry_install = install_candidates
        .into_iter()
        .find(|path| looks_like_lazer_install(path));
    let configured_path_string = configured_path.map(display_path);
    // 手动选中安装根（含直接选中 `current/` 子目录）时沿用该安装根，
    // 数据根仍走自动检测；仅凭 osu!.exe 的 stable 目录不会被认作安装根。
    let configured_install = configured_path
        .map(effective_lazer_install_root)
        .filter(|path| looks_like_lazer_install(path))
        .map(Path::to_path_buf);

    let (install_root, data_candidate) = match configured_path {
        Some(path) if is_lazer_data_root(path) => {
            (registry_install.clone(), Some(path.to_path_buf()))
        }
        Some(_) if configured_install.is_some() => (configured_install, ini_data_root),
        Some(path) => (registry_install.clone(), Some(path.to_path_buf())),
        None => (registry_install.clone(), ini_data_root),
    };

    let mut errors = Vec::new();
    let data_root = data_candidate.and_then(|path| match path.canonicalize() {
        Ok(path) => Some(path),
        Err(error) => {
            errors.push(format!("无法访问 lazer 数据目录：{error}"));
            None
        }
    });
    if data_root.is_none() && errors.is_empty() {
        errors.push("未自动检测到 lazer 数据目录，请手动选择数据目录".into());
    }
    if let Some(root) = data_root.as_deref()
        && !is_lazer_data_root(root)
    {
        errors.push("lazer 数据目录必须同时包含 client.realm 和 files".into());
    }
    let repository_root = data_root
        .as_ref()
        .map(|root| root.join("files"))
        .filter(|path| path.is_dir());
    let install_root = install_root.and_then(|path| path.canonicalize().ok().or(Some(path)));
    let version = install_root.as_deref().and_then(read_lazer_version);

    ResolvedSource {
        status: LocalSourceStatus {
            client: LocalClient::Lazer,
            mode,
            configured_path: configured_path_string,
            install_root: install_root.as_deref().map(display_path),
            data_root: data_root.as_deref().map(display_path),
            version,
            valid: errors.is_empty() && repository_root.is_some(),
            validation_errors: errors,
            capabilities: LocalCapabilities::for_client(LocalClient::Lazer),
            last_scanned_at: None,
        },
        beatmap_root: None,
        skin_root: None,
        repository_root,
    }
}

/// 解析用于启动客户端的可执行文件，统一自动与手动两种来源：`root` 传自动
/// 探测或手动选择的安装根，`None` 时回退平台自动探测。Windows 按 OPP
/// `d12ba82` 在安装根内定位 `osu!.exe`，对`current/` 与安装根依次校验：只有
/// `osu!.exe` 与任一 lazer 标记同目录的目录才能启动 lazer，无标记 exe 不因
/// `current/` 存在或父目录 `sq.version` 被启动；stable 目录不得带 lazer 布局
/// 标记。类 Unix 改用 `PATH` 中的系统命令（stable → `osu-wine`，lazer →
/// `osu-lazer`），安装根不参与。
pub fn launch_path(client: LocalClient, root: Option<&Path>) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let root = match root {
            Some(path) => path.to_path_buf(),
            None => auto_client_install_root(client)?,
        };
        windows_client_executable(client, &root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        crate::infrastructure::platform::game_command(&client.to_string())
            .and_then(crate::infrastructure::platform::find_in_path)
    }
}

/// Windows：在安装根内定位可执行文件并校验目录身份，身份不符时返回 `None`。
/// 按 OPP `d12ba82`：`current/` 与安装根依次校验，`osu!.exe` 必须与任一
/// lazer 标记同目录才可启动；stable 目录不得带 lazer 布局标记。
#[cfg(windows)]
fn windows_client_executable(client: LocalClient, root: &Path) -> Option<PathBuf> {
    let root = effective_lazer_install_root(root);
    match client {
        LocalClient::Stable => {
            let executable = root.join("osu!.exe");
            (executable.is_file() && !looks_like_lazer_install(root)).then_some(executable)
        }
        LocalClient::Lazer => [root.join("current"), root.to_path_buf()]
            .into_iter()
            .find(|dir| is_marked_lazer_executable(dir))
            .map(|dir| dir.join("osu!.exe")),
    }
}

/// Windows：自动探测时的安装根候选，按客户端身份标记过滤。
#[cfg(windows)]
fn auto_client_install_root(client: LocalClient) -> Option<PathBuf> {
    let candidates = match client {
        LocalClient::Stable => crate::infrastructure::platform::stable_install_candidates(),
        LocalClient::Lazer => crate::infrastructure::platform::lazer_install_candidates(),
    };
    candidates.into_iter().find(|path| match client {
        LocalClient::Stable => path.join("osu!.exe").is_file() && !looks_like_lazer_install(path),
        LocalClient::Lazer => looks_like_lazer_install(path),
    })
}

/// 解析 stable 谱面目录：优先取 `BeatmapDirectory` 配置（相对路径按安装根
/// 拼接），未配置时回退到 `Songs`。
fn resolve_stable_beatmap_directory(root: &Path) -> Option<PathBuf> {
    if let Some(value) = latest_stable_config_value(root, "BeatmapDirectory") {
        let path = PathBuf::from(value);
        return Some(if path.is_absolute() {
            path
        } else {
            root.join(path)
        });
    }
    Some(root.join("Songs"))
}

/// 读取 stable 版本号（配置中的 `LastVersion`）。
fn read_stable_version(root: &Path) -> Option<String> {
    latest_stable_config_value(root, "LastVersion")
}

/// stable 会为每个系统用户生成独立的 `osu!.<user>.cfg`；按修改时间从新到旧
/// 查找第一个包含目标键的配置文件。
fn latest_stable_config_value(root: &Path, key: &str) -> Option<String> {
    let mut configs = fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("osu!.") && name.ends_with(".cfg")
        })
        .collect::<Vec<_>>();
    configs.sort_by_key(|entry| {
        std::cmp::Reverse(
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH),
        )
    });
    configs.into_iter().find_map(|entry| {
        let text = decode_text(&fs::read(entry.path()).ok()?);
        config_value(&text, key)
    })
}

/// 从 ini 文本中查找 `key = value` 行；键大小写不敏感，值去掉首尾引号。
fn config_value(text: &str, wanted: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case(wanted)
            .then(|| value.trim().trim_matches('"').to_string())
    })
}

/// 判定 lazer 数据根：必须同时包含 `client.realm` 文件与 `files` 目录。
fn is_lazer_data_root(path: &Path) -> bool {
    path.join("client.realm").is_file() && path.join("files").is_dir()
}

/// lazer 安装产物标记（.NET apphost 的托管程序集与运行时配置，及更新器版本
/// 文件），与 OPP `d12ba82` 一致：`osu!.exe` 必须伴随其中之一才被认定为
/// lazer 客户端。
use crate::infrastructure::platform::LAZER_INSTALL_MARKERS;

/// 目录内的 `osu!.exe` 与任一标记同目录时才认定为 lazer 客户端；无标记的
/// `osu!.exe` 可能是 stable 或陌生程序，一律不受信。
fn is_marked_lazer_executable(directory: &Path) -> bool {
    directory.join("osu!.exe").is_file()
        && LAZER_INSTALL_MARKERS
            .iter()
            .any(|marker| directory.join(marker).is_file())
}

/// 判定目录是否为 lazer 安装目录（安装器布局或 `current/` 自更新布局）。
/// 仅凭 `osu!.exe` 不再认定：stable 安装目录同样包含该文件，必须看到
/// `sq.version`、`current/` 布局或与 `osu!.exe` 同目录的运行时标记。
fn looks_like_lazer_install(path: &Path) -> bool {
    let current = path.join("current");
    path.join("sq.version").is_file()
        || is_marked_lazer_executable(path)
        || (current.is_dir()
            && (current.join("osu!.exe").is_file()
                || current.join("sq.version").is_file()
                || path.join("osu!.exe").is_file()
                || LAZER_INSTALL_MARKERS
                    .iter()
                    .any(|marker| current.join(marker).is_file())))
}

/// 手动选中 `current/` 子目录时回退到其安装根目录再校验与定位。
fn effective_lazer_install_root(path: &Path) -> &Path {
    if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("current"))
    {
        let parent = path.parent().unwrap_or(path);
        if looks_like_lazer_install(parent) {
            return parent;
        }
    }
    path
}

/// 从 `sq.version` 文件的 `<version>` 标签中提取 lazer 版本号。
fn read_lazer_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("sq.version"))
        .or_else(|_| fs::read_to_string(root.join("current").join("sq.version")))
        .ok()?;
    let (_, after) = text.split_once("<version>")?;
    let (version, _) = after.split_once("</version>")?;
    Some(version.trim().to_string())
}

/// 去掉 Windows 规范化路径的 `\\?\` 与 `\\?\UNC\` 前缀，得到可展示的路径。
fn display_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(network_path) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{network_path}")
    } else if let Some(local_path) = value.strip_prefix(r"\\?\") {
        local_path.to_string()
    } else {
        value.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupted_source_blocks_auto_detection_and_edit_until_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sources.json");
        fs::write(&file, b"{").unwrap();
        let resolver = SourceResolver::load(dir.path()).unwrap();
        assert_eq!(
            resolver.resolve(LocalClient::Stable).unwrap_err().code,
            "LOCAL_SOURCE_CONFIG_INVALID"
        );
        assert!(resolver.reset(LocalClient::Stable).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"{");
        fs::remove_file(&file).unwrap();
        let source = dir.path().join("stable");
        fs::create_dir_all(source.join("Songs")).unwrap();
        fs::write(
            file.with_extension("json.bak"),
            serde_json::json!({"stable":source}).to_string(),
        )
        .unwrap();
        assert!(resolver.resolve(LocalClient::Stable).unwrap().status.valid);
        assert!(file.is_file());
        fs::create_dir(file.with_extension("json.tmp")).unwrap();
        assert!(resolver.reset(LocalClient::Stable).is_err());
        assert_eq!(
            resolver
                .resolve(LocalClient::Stable)
                .unwrap()
                .status
                .configured_path,
            Some(display_path(&source))
        );
    }

    /// lazer 安装目录布局变体，供测试构造不同标记组合。
    enum LazerLayout {
        /// 安装器布局：根目录 `osu!.exe` + `sq.version`。
        Installer,
        /// 自更新布局：`current/` 内 `osu!.exe` 与 .NET 运行时标记。
        Current,
        /// 自更新布局：`current/` 仅 `sq.version`（无客户端）。
        CurrentVersionOnly,
        /// 伪布局：根目录有 `sq.version`，`current/` 仅无标记 `osu!.exe`。
        UnmarkedCurrent,
        /// 仅根目录一个无标记 `osu!.exe`。
        BareExecutable,
    }

    /// 安装根与其 `current/` 子目录都能读到 lazer 版本号。
    #[test]
    fn lazer_version_accepts_current_directory_as_install_root() {
        let directory = tempfile::tempdir().unwrap();
        let current = directory.path().join("current");
        fs::create_dir(&current).unwrap();
        fs::write(
            current.join("sq.version"),
            "<version>2026.804.2-lazer</version>",
        )
        .unwrap();
        assert_eq!(
            read_lazer_version(directory.path()).as_deref(),
            Some("2026.804.2-lazer")
        );
        assert_eq!(
            read_lazer_version(&current).as_deref(),
            Some("2026.804.2-lazer")
        );
    }

    /// `BeatmapDirectory` 同时支持相对路径与绝对路径。
    #[test]
    fn resolves_relative_and_absolute_beatmap_directories() {
        let directory = tempfile::tempdir().expect("temp directory");
        fs::write(
            directory.path().join("osu!.user.cfg"),
            "BeatmapDirectory = CustomSongs",
        )
        .expect("write config");
        assert_eq!(
            resolve_stable_beatmap_directory(directory.path()),
            Some(directory.path().join("CustomSongs"))
        );

        let absolute = directory.path().join("ExternalSongs");
        fs::write(
            directory.path().join("osu!.user.cfg"),
            format!("BeatmapDirectory = {}", absolute.display()),
        )
        .expect("write config");
        assert_eq!(
            resolve_stable_beatmap_directory(directory.path()),
            Some(absolute)
        );
    }

    /// 目录特征校验：stable 认 `osu!.exe`/`Songs`，lazer 认 `client.realm`/`files`。
    #[test]
    fn validates_stable_and_lazer_features() {
        let stable = tempfile::tempdir().expect("stable");
        fs::write(stable.path().join("osu!.exe"), []).expect("exe");
        fs::create_dir(stable.path().join("Songs")).expect("songs");
        assert!(resolve_stable(Some(stable.path())).status.valid);

        let lazer = tempfile::tempdir().expect("lazer");
        fs::write(lazer.path().join("client.realm"), []).expect("realm");
        fs::create_dir(lazer.path().join("files")).expect("files");
        assert!(
            resolve_lazer_with_ini(Some(lazer.path()), None)
                .status
                .valid
        );
    }

    /// 自动检测时 storage.ini 指向的目录无条件作为数据根（默认目录即便残留
    /// client.realm 也不用）；手动选择则优先于 ini。
    #[test]
    fn auto_detection_follows_ini_and_manual_selection_wins() {
        let manual = tempfile::tempdir().expect("manual");
        fs::write(manual.path().join("client.realm"), []).expect("realm");
        fs::create_dir(manual.path().join("files")).expect("files");

        let ini_target = tempfile::tempdir().expect("ini target");
        fs::write(ini_target.path().join("client.realm"), []).expect("realm");
        fs::create_dir(ini_target.path().join("files")).expect("files");

        let auto = resolve_lazer_with_ini(None, Some(ini_target.path().to_path_buf()));
        assert!(auto.status.valid);
        assert_eq!(
            auto.status.data_root,
            Some(display_path(&ini_target.path().canonicalize().unwrap()))
        );

        let manual_resolved =
            resolve_lazer_with_ini(Some(manual.path()), Some(ini_target.path().to_path_buf()));
        assert!(manual_resolved.status.valid);
        assert_eq!(
            manual_resolved.status.data_root,
            Some(display_path(&manual.path().canonicalize().unwrap()))
        );
    }

    /// 覆盖设置持久化后重新加载仍保持 `Override` 模式。
    #[test]
    fn manual_override_round_trips() {
        let app_data = tempfile::tempdir().expect("app data");
        let stable = tempfile::tempdir().expect("stable");
        fs::write(stable.path().join("osu!.exe"), []).expect("exe");
        fs::create_dir(stable.path().join("Songs")).expect("songs");
        let resolver = SourceResolver::load(app_data.path()).expect("resolver");
        let status = resolver
            .set_override(LocalClient::Stable, stable.path())
            .expect("override");
        assert_eq!(status.status.mode, SourceMode::Override);

        let reloaded = SourceResolver::load(app_data.path()).expect("reload");
        assert_eq!(
            reloaded
                .resolve(LocalClient::Stable)
                .expect("resolve")
                .status
                .mode,
            SourceMode::Override
        );
    }

    /// 本机验收测试：验证注册表 / XDG 等真实自动探测路径可用。
    #[test]
    #[ignore = "machine acceptance test"]
    fn auto_detects_opt_in_machine_sources() {
        let app_data = tempfile::tempdir().expect("app data");
        let resolver = SourceResolver::load(app_data.path()).expect("resolver");
        for client in [LocalClient::Stable, LocalClient::Lazer] {
            let source = resolver.resolve(client).expect("source");
            println!(
                "{}",
                serde_json::to_string_pretty(&source.status).expect("status json")
            );
            assert!(
                source.status.valid,
                "{}",
                source.status.validation_errors.join("; ")
            );
        }
    }

    /// 写出一个带 lazer 安装标记（运行时文件、`sq.version`、`current/`）的目录。
    fn write_lazer_install(directory: &Path, layout: LazerLayout) {
        match layout {
            LazerLayout::Installer => {
                fs::write(directory.join("osu!.exe"), []).expect("exe");
                fs::write(directory.join("sq.version"), "<version>1</version>").expect("version");
            }
            LazerLayout::Current => {
                let current = directory.join("current");
                fs::create_dir(&current).expect("current");
                fs::write(current.join("osu!.exe"), []).expect("exe");
                fs::write(current.join("osu!.runtimeconfig.json"), []).expect("runtimeconfig");
                fs::write(current.join("osu!.deps.json"), []).expect("deps");
                fs::write(current.join("osu!.dll"), []).expect("dll");
            }
            LazerLayout::CurrentVersionOnly => {
                let current = directory.join("current");
                fs::create_dir(&current).expect("current");
                fs::write(
                    current.join("sq.version"),
                    "<version>2026.804.2-lazer</version>",
                )
                .expect("version");
            }
            LazerLayout::UnmarkedCurrent => {
                fs::write(directory.join("sq.version"), "<version>1</version>").expect("version");
                let current = directory.join("current");
                fs::create_dir(&current).expect("current");
                fs::write(current.join("osu!.exe"), []).expect("exe");
            }
            LazerLayout::BareExecutable => {
                fs::write(directory.join("osu!.exe"), []).expect("exe");
            }
        }
    }

    /// 写出一个可识别的 stable 目录（`osu!.exe` + `Songs`）。
    fn write_stable_install(directory: &Path) {
        fs::write(directory.join("osu!.exe"), []).expect("exe");
        fs::create_dir(directory.join("Songs")).expect("songs");
    }

    /// 写出一个可识别的 lazer 数据根（`client.realm` + `files`）。
    fn write_lazer_data_root(directory: &Path) {
        fs::write(directory.join("client.realm"), []).expect("realm");
        fs::create_dir(directory.join("files")).expect("files");
    }

    /// stable 目录不得带 lazer 布局标记：手动选中的 `current/` 布局目录
    /// 报错而不是靠 osu!.exe 误判为 stable。
    #[test]
    fn stable_rejects_lazer_layout_directory() {
        let directory = tempfile::tempdir().expect("lazer install");
        write_lazer_install(directory.path(), LazerLayout::Current);
        let resolved = resolve_stable(Some(directory.path()));
        assert!(!resolved.status.valid);
        assert!(
            resolved
                .status
                .validation_errors
                .iter()
                .any(|error| error.contains("lazer"))
        );
    }

    /// stable 目录即使带 `Songs`，只要 `osu!.exe` 伴随任一 lazer 同目录
    /// 标记即被拒绝。
    #[test]
    fn stable_rejects_lazer_marker_files_in_install_root() {
        let directory = tempfile::tempdir().expect("mixed");
        write_stable_install(directory.path());
        fs::write(directory.path().join("osu.Game.dll"), []).expect("marker");
        let resolved = resolve_stable(Some(directory.path()));
        assert!(!resolved.status.valid);
        assert!(
            resolved
                .status
                .validation_errors
                .iter()
                .any(|error| error.contains("lazer"))
        );
    }

    /// 假 `current/` 布局（无标记 exe + 伪装的 current/ 子目录）不得被
    /// stable 接受。
    #[test]
    fn stable_rejects_fake_current_layout() {
        let directory = tempfile::tempdir().expect("fake current");
        fs::write(directory.path().join("osu!.exe"), []).expect("exe");
        let current = directory.path().join("current");
        fs::create_dir(&current).expect("current");
        fs::write(current.join("osu!.exe"), []).expect("exe");
        fs::write(current.join("readme.txt"), []).expect("junk");
        assert!(looks_like_lazer_install(directory.path()));
        let resolved = resolve_stable(Some(directory.path()));
        assert!(!resolved.status.valid);
        assert!(
            resolved
                .status
                .validation_errors
                .iter()
                .any(|error| error.contains("lazer"))
        );
    }

    /// 自动探测时跳过带 lazer 标记的候选目录；候选全部不可用才报未检测到。
    #[test]
    fn stable_auto_detection_skips_lazer_marked_candidates() {
        let lazer_marked = tempfile::tempdir().expect("lazer install");
        write_lazer_install(lazer_marked.path(), LazerLayout::Installer);
        let stable = tempfile::tempdir().expect("stable");
        write_stable_install(stable.path());

        let resolved = resolve_stable_with_candidates(
            None,
            vec![
                lazer_marked.path().to_path_buf(),
                stable.path().to_path_buf(),
            ],
        );
        assert!(
            resolved.status.valid,
            "{:?}",
            resolved.status.validation_errors
        );
        assert_eq!(
            resolved.status.install_root,
            Some(display_path(&stable.path().canonicalize().unwrap()))
        );

        let missing = resolve_stable_with_candidates(None, vec![lazer_marked.path().to_path_buf()]);
        assert!(!missing.status.valid);
        assert_eq!(missing.status.install_root, None);
    }

    /// 仅凭 osu!.exe 不能认定 lazer 安装根；`current/` 布局（含只有
    /// sq.version 的）必须被识别并读到版本号。
    #[test]
    fn lazer_install_identity_requires_lazer_markers() {
        let bare = tempfile::tempdir().expect("bare");
        write_lazer_install(bare.path(), LazerLayout::BareExecutable);
        let data = tempfile::tempdir().expect("data");
        write_lazer_data_root(data.path());

        let bare_resolved = resolve_lazer_with_candidates(
            Some(bare.path()),
            Some(data.path().to_path_buf()),
            Vec::new(),
        );
        assert!(!bare_resolved.status.valid);
        assert_eq!(bare_resolved.status.install_root, None);

        let current_only = tempfile::tempdir().expect("current layout");
        write_lazer_install(current_only.path(), LazerLayout::CurrentVersionOnly);
        let marked = resolve_lazer_with_candidates(
            None,
            Some(data.path().to_path_buf()),
            vec![current_only.path().to_path_buf()],
        );
        assert!(marked.status.valid, "{:?}", marked.status.validation_errors);
        assert_eq!(
            marked.status.install_root,
            Some(display_path(&current_only.path().canonicalize().unwrap()))
        );
        assert_eq!(marked.status.version.as_deref(), Some("2026.804.2-lazer"));
    }

    /// 各标记与 `osu!.exe` 同目录才认定为 lazer 客户端（缺一不可），stable
    /// 拒绝这类目录；根目录 `sq.version` 配无标记 `current/osu!.exe` 仍属
    /// lazer 布局，但其中的无标记 exe 不因此受信。
    #[test]
    fn lazer_identity_requires_same_directory_markers() {
        for marker in LAZER_INSTALL_MARKERS {
            let directory = tempfile::tempdir().expect("marked");
            fs::write(directory.path().join("osu!.exe"), []).expect("exe");
            fs::write(directory.path().join(marker), []).expect("marker");
            assert!(is_marked_lazer_executable(directory.path()), "{marker}");
            assert!(looks_like_lazer_install(directory.path()), "{marker}");
            let resolved = resolve_stable(Some(directory.path()));
            assert!(!resolved.status.valid, "{marker}");
            assert!(
                resolved
                    .status
                    .validation_errors
                    .iter()
                    .any(|error| error.contains("lazer")),
                "{marker}"
            );
        }

        let bare = tempfile::tempdir().expect("bare");
        fs::write(bare.path().join("osu!.exe"), []).expect("exe");
        assert!(!is_marked_lazer_executable(bare.path()));
        assert!(!looks_like_lazer_install(bare.path()));

        let unmarked_current = tempfile::tempdir().expect("unmarked current");
        write_lazer_install(unmarked_current.path(), LazerLayout::UnmarkedCurrent);
        assert!(looks_like_lazer_install(unmarked_current.path()));
        assert!(!is_marked_lazer_executable(
            &unmarked_current.path().join("current")
        ));
    }

    /// 手动选中 `current/` 子目录时回退到其安装根，数据根仍走自动检测。
    #[test]
    fn lazer_accepts_current_directory_selection() {
        let install = tempfile::tempdir().expect("install");
        write_lazer_install(install.path(), LazerLayout::Current);
        let data = tempfile::tempdir().expect("data");
        write_lazer_data_root(data.path());

        let resolved = resolve_lazer_with_candidates(
            Some(&install.path().join("current")),
            Some(data.path().to_path_buf()),
            Vec::new(),
        );
        assert!(
            resolved.status.valid,
            "{:?}",
            resolved.status.validation_errors
        );
        assert_eq!(
            resolved.status.install_root,
            Some(display_path(&install.path().canonicalize().unwrap()))
        );
        assert_eq!(
            resolved.status.data_root,
            Some(display_path(&data.path().canonicalize().unwrap()))
        );
    }

    /// Windows 上按目录标记校验身份并定位可执行文件。
    #[cfg(windows)]
    #[test]
    fn windows_launch_path_verifies_client_identity() {
        let stable = tempfile::tempdir().expect("stable");
        write_stable_install(stable.path());
        assert_eq!(
            launch_path(LocalClient::Stable, Some(stable.path())),
            Some(stable.path().join("osu!.exe"))
        );
        // 同一目录只有 osu!.exe，不满足 lazer 身份标记。
        assert_eq!(launch_path(LocalClient::Lazer, Some(stable.path())), None);

        let current_layout = tempfile::tempdir().expect("lazer");
        write_lazer_install(current_layout.path(), LazerLayout::Current);
        // stable 身份不得命中带 lazer 标记的目录。
        assert_eq!(
            launch_path(LocalClient::Stable, Some(current_layout.path())),
            None
        );
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(current_layout.path())),
            Some(current_layout.path().join("current").join("osu!.exe"))
        );
        // 直接选中 current/ 子目录同样可定位。
        assert_eq!(
            launch_path(
                LocalClient::Lazer,
                Some(&current_layout.path().join("current"))
            ),
            Some(current_layout.path().join("current").join("osu!.exe"))
        );

        let installer = tempfile::tempdir().expect("installer");
        write_lazer_install(installer.path(), LazerLayout::Installer);
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(installer.path())),
            Some(installer.path().join("osu!.exe"))
        );

        // current/ 内没有带标记的 osu!.exe，不得启动任何文件。
        let version_only = tempfile::tempdir().expect("version only");
        write_lazer_install(version_only.path(), LazerLayout::CurrentVersionOnly);
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(version_only.path())),
            None
        );
    }

    /// OPP `d12ba82`：五个标记逐个校验，`osu!.exe` 必须与任一 lazer 标记
    /// 同目录才能启动 lazer；无标记 exe 只能以 stable 身份启动。
    #[cfg(windows)]
    #[test]
    fn windows_lazer_launch_requires_same_directory_marker() {
        for marker in LAZER_INSTALL_MARKERS {
            let directory = tempfile::tempdir().expect("marked");
            fs::write(directory.path().join("osu!.exe"), []).expect("exe");
            fs::write(directory.path().join(marker), []).expect("marker");
            assert_eq!(
                launch_path(LocalClient::Lazer, Some(directory.path())),
                Some(directory.path().join("osu!.exe")),
                "marker: {marker}"
            );
        }

        let bare = tempfile::tempdir().expect("bare");
        fs::write(bare.path().join("osu!.exe"), []).expect("exe");
        assert_eq!(launch_path(LocalClient::Lazer, Some(bare.path())), None);
        assert_eq!(
            launch_path(LocalClient::Stable, Some(bare.path())),
            Some(bare.path().join("osu!.exe"))
        );
    }

    /// OPP `d12ba82`：`current/` 与安装根依次校验——根目录无标记 exe 不因
    /// `current/` 存在而被启动，`current/` 无标记 exe 不因父目录 `sq.version`
    /// 被启动；两处都带标记时优先 current 目录。
    #[cfg(windows)]
    #[test]
    fn windows_lazer_launch_prefers_marked_current() {
        let mixed = tempfile::tempdir().expect("mixed");
        fs::write(mixed.path().join("osu!.exe"), []).expect("exe");
        let current = mixed.path().join("current");
        fs::create_dir(&current).expect("current");
        fs::write(current.join("osu!.exe"), []).expect("exe");
        fs::write(current.join("osu!.dll"), []).expect("marker");
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(mixed.path())),
            Some(current.join("osu!.exe"))
        );

        let parent_marked = tempfile::tempdir().expect("parent marked");
        write_lazer_install(parent_marked.path(), LazerLayout::UnmarkedCurrent);
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(parent_marked.path())),
            None
        );

        let both = tempfile::tempdir().expect("both");
        write_lazer_install(both.path(), LazerLayout::Installer);
        write_lazer_install(both.path(), LazerLayout::Current);
        assert_eq!(
            launch_path(LocalClient::Lazer, Some(both.path())),
            Some(both.path().join("current").join("osu!.exe"))
        );
    }

    /// 类 Unix 上改用 PATH 中的系统命令，安装根不参与解析。
    #[cfg(not(windows))]
    #[test]
    fn unix_launch_path_uses_path_command() {
        for client in [LocalClient::Stable, LocalClient::Lazer] {
            assert_eq!(
                launch_path(client, None),
                crate::infrastructure::platform::game_command(&client.to_string())
                    .and_then(crate::infrastructure::platform::find_in_path),
            );
        }
    }
}
