//! 平台抽象层：把所有操作系统差异业务模块面向这里的函数与 [`Capabilities`]
//! 不再各自散写 `#[cfg(...)]` 判断

use std::env;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

use serde::Serialize;

/// SQLite WAL requires a local filesystem; reject recognized network volumes.
///
/// SQLite 的 WAL 与原子改名在网络卷上不可靠，因此按平台识别网络位置
/// （Windows 的 UNC 路径／映射网络盘，Linux 的 NFS、CIFS 等挂载）并直接拒绝。
pub fn validate_local_database_directory(path: &Path) -> crate::error::CommandResult<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::path::{Component, Prefix};
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;
        // 从路径前缀判别：UNC 前缀本身就是网络共享；盘符需查询驱动器类型。
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            match prefix.kind() {
                Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) => {
                    return Err(crate::error::CommandError::new(
                        "DATABASE_NETWORK_DIRECTORY",
                        "请选择本机磁盘目录，数据库不支持网络共享",
                    ));
                }
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    let root = format!("{}:\\", char::from(letter));
                    let wide: Vec<u16> = std::ffi::OsStr::new(&root)
                        .encode_wide()
                        .chain(Some(0))
                        .collect();
                    // SAFETY: wide is a valid null-terminated drive-root string.
                    if unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_REMOTE {
                        return Err(crate::error::CommandError::new(
                            "DATABASE_NETWORK_DIRECTORY",
                            "请选择本机磁盘目录，数据库不支持映射网络驱动器",
                        ));
                    }
                }
                _ => {
                    return Err(crate::error::CommandError::new(
                        "DATABASE_PATH_INVALID",
                        "请选择本机磁盘上的普通文件夹",
                    ));
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        // 解析 /proc/self/mountinfo：找到覆盖目标路径的最长挂载点，
        // 取其文件系统类型，再对照网络文件系统黑名单判断。
        let mount_path = Path::new("/proc/self/mountinfo");
        let mounts = crate::infrastructure::local_database::fs_io(
            "read_mounts",
            mount_path,
            fs::read_to_string(mount_path),
        )?;
        let filesystem = mounts
            .lines()
            .filter_map(|line| {
                let (fields, details) = line.split_once(" - ")?;
                let mount = fields
                    .split_whitespace()
                    .nth(4)?
                    .replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\");
                let fs_type = details.split_whitespace().next()?;
                path.starts_with(&mount).then_some((mount.len(), fs_type))
            })
            .max_by_key(|(length, _)| *length)
            .map(|(_, fs_type)| fs_type);
        if filesystem.is_some_and(|fs_type| {
            matches!(
                fs_type,
                "nfs"
                    | "nfs4"
                    | "cifs"
                    | "smb3"
                    | "9p"
                    | "ceph"
                    | "afs"
                    | "fuse.sshfs"
                    | "fuse.rclone"
                    | "fuse.glusterfs"
                    | "fuse.davfs"
            )
        }) {
            return Err(crate::error::CommandError::new(
                "DATABASE_NETWORK_DIRECTORY",
                "请选择本机磁盘目录，数据库不支持网络挂载",
            ));
        }
    }
    Ok(())
}

/// 当前操作系统（编译期常量）。目前仅适配 `"windows"` 与 `"linux"`。
pub fn current_os() -> &'static str {
    env::consts::OS
}

/// 用户主目录。
pub fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// 类 Unix 用户数据目录：优先 `XDG_DATA_HOME`，回退到 `~/.local/share`。
#[cfg(not(windows))]
pub fn data_dir() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".local").join("share")))
}

/// 默认下载目录（`~/Downloads`）。
pub fn default_download_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join("Downloads"))
}

/// osu!stable 自动检测候选目录
pub fn stable_install_candidates() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        if let Some(install) = registry_install(|name| name.eq_ignore_ascii_case("osu!")) {
            candidates.push(install);
        }
        if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            candidates.push(local.join("osu!"));
        }
        candidates
    }
    #[cfg(not(windows))]
    {
        // osu-wine 方案的实际安装目录是 `osu-wine/osu!`。
        data_dir()
            .into_iter()
            .map(|data| data.join("osu-wine").join("osu!"))
            .collect()
    }
}

/// osu!lazer 安装候选目录
pub fn lazer_install_candidates() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        if let Some(install) = registry_install(|name| {
            let name = name.to_ascii_lowercase();
            name.contains("osu!") && (name.contains("lazer") || name == "osu!")
        }) {
            candidates.push(install);
        }
        if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            for name in ["osu", "osu!", "osulazer"] {
                candidates.push(local.join(name));
            }
        }
        candidates
    }
    #[cfg(not(windows))]
    {
        data_dir()
            .into_iter()
            .map(|data| data.join("osu"))
            .collect()
    }
}

/// osu!lazer 数据根（含 `client.realm` 与 `storage.ini`）。Windows 为
/// `%APPDATA%/osu`，类 Unix 为 `~/.local/share/osu`。
pub fn lazer_data_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|appdata| appdata.join("osu"))
    }
    #[cfg(not(windows))]
    {
        data_dir().map(|data| data.join("osu"))
    }
}

/// 读取 lazer `storage.ini` 中的 `FullPath`（用户自定义的数据目录）。
fn read_storage_ini_fullpath(storage_ini: &Path) -> Option<PathBuf> {
    let reader = io::BufReader::new(fs::File::open(storage_ini).ok()?);
    for line in reader.lines().map_while(Result::ok) {
        let Some(value) = line
            .strip_prefix("FullPath")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
        else {
            continue;
        };
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    None
}

/// 解析 osu!lazer 实际使用的数据根：`storage.ini` 的 `FullPath` 存在时
/// 无条件只认它，不回退；没有 ini 才用默认数据根。
pub fn resolve_lazer_data_root() -> Option<PathBuf> {
    let data_root = lazer_data_root()?;
    read_storage_ini_fullpath(&data_root.join("storage.ini")).or(Some(data_root))
}

/// Linux 上启动/识别 osu! 客户端用的系统命令名（stable → `osu-wine`，lazer →
/// `osu-lazer`）。Windows 调用方使用安装目录内的可执行文件。
#[cfg(not(windows))]
pub fn game_command(client: &str) -> Option<&'static str> {
    match client {
        "stable" => Some("osu-wine"),
        "lazer" => Some("osu-lazer"),
        _ => None,
    }
}

/// osu! 客户端的进程状态：只有能明确探测到在运行或确认未运行时才给出
/// `Running`／`Stopped`；同名进程无法归属到具体客户端、探测手段本身失败等
/// 情况一律是 `Unknown`，调用方（涉及文件写入）应按“可能仍在运行”保守处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Stopped,
    Unknown,
}

/// osu! 客户端类别。Windows 上 stable 与 lazer 的进程镜像同名（`osu!.exe`），
/// 需要结合镜像所在目录的安装产物才能归属。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GameClient {
    Stable,
    Lazer,
}

fn parse_client(client: &str) -> Option<GameClient> {
    match client {
        "stable" => Some(GameClient::Stable),
        "lazer" => Some(GameClient::Lazer),
        _ => None,
    }
}

/// osu!lazer 安装目录特征（.NET apphost 发布残留的托管程序集与运行时配置）。
pub(crate) const LAZER_INSTALL_MARKERS: [&str; 5] = [
    "osu!.dll",
    "osu.Game.dll",
    "osu!.runtimeconfig.json",
    "osu!.deps.json",
    "sq.version",
];

/// osu!stable 安装目录特征（主数据库或谱面目录）。
#[cfg(any(windows, test))]
const STABLE_INSTALL_MARKERS: [&str; 2] = ["osu!.db", "Songs"];

/// 按目录内存在的特征文件归属客户端，两不匹配时为 `None`。特征存在性由
/// `exists` 闭包提供，纯函数便于用标记集合做跨平台单测。
#[cfg(any(windows, test))]
fn classify_markers(exists: impl Fn(&str) -> bool) -> Option<GameClient> {
    if LAZER_INSTALL_MARKERS.iter().any(|marker| exists(marker)) {
        Some(GameClient::Lazer)
    } else if STABLE_INSTALL_MARKERS.iter().any(|marker| exists(marker)) {
        Some(GameClient::Stable)
    } else {
        None
    }
}

/// 归属某个进程镜像所在目录。
#[cfg(windows)]
fn classify_install_dir(dir: &Path) -> Option<GameClient> {
    classify_markers(|marker| dir.join(marker).exists())
}

/// 由全部同名进程的归属结果聚合出状态：枚举确认不存在同名进程才允许断言
/// `Stopped`；存在本客户端进程即 `Running`；只剩无法归属的进程时它也可能就是
/// 目标客户端，只能返回 `Unknown`。
#[cfg(any(windows, test))]
fn state_from_classifications(client: GameClient, found: &[Option<GameClient>]) -> ProcessState {
    if found.is_empty() {
        return ProcessState::Stopped;
    }
    if found.contains(&Some(client)) {
        ProcessState::Running
    } else {
        ProcessState::Unknown
    }
}

/// 由「枚举到的同名进程镜像路径列表」聚合进程状态：`None` 表示枚举失效或某个
/// 同名进程的镜像路径读不出来（目标可能恰在其中），与「只剩无法归属的进程」
/// 一样只能 `Unknown`；空列表（确认无同名进程）是唯一允许 `Stopped` 的情形。
/// `classify` 参数化后可用假路径与假归属做不依赖真实进程的跨平台单测。
#[cfg(any(windows, test))]
fn state_from_image_paths(
    client: GameClient,
    paths: Option<&[PathBuf]>,
    classify: impl Fn(&Path) -> Option<GameClient>,
) -> ProcessState {
    let Some(paths) = paths else {
        return ProcessState::Unknown;
    };
    let found: Vec<Option<GameClient>> = paths
        .iter()
        .map(|path| path.parent().and_then(&classify))
        .collect();
    state_from_classifications(client, &found)
}

/// 探测某个 osu! 客户端当前的进程状态。
///
/// Windows 上 stable 与 lazer 的可执行文件同名（均为 `osu!.exe`），仅凭镜像名
/// 无法归属：用 ToolHelp32 枚举全部同名进程，再以 OpenProcess +
/// `QueryFullProcessImageNameW` 读取完整镜像路径，按进程所在目录的安装产物
/// 归类（lazer 特征：`osu!.dll`／`osu.Game.dll`／`osu!.runtimeconfig.json`／
/// `osu!.deps.json`／`sq.version` 任一；stable 特征：`osu!.db` 或 `Songs`）。
/// 归类不了的进程（目录特征两不匹配）不能证明任何客户端停了，因此只有枚举
/// 确认不存在同名进程才返回 `Stopped`，枚举本身失败（快照创建失败、遍历异常、
/// 同名进程的镜像路径读不出等）返回 `Unknown`。Linux 按 `/proc` 的 comm 匹配，
/// `/proc` 枚举失败或 comm 非「不存在」的读取失败同理返回 `Unknown`。
pub fn game_process_state(client: &str) -> ProcessState {
    let Some(client) = parse_client(client) else {
        return ProcessState::Unknown;
    };
    #[cfg(windows)]
    {
        state_from_image_paths(
            client,
            windows_osu_image_paths().as_deref(),
            classify_install_dir,
        )
    }
    #[cfg(not(windows))]
    {
        match client {
            GameClient::Stable => linux_game_state(|comm| comm.ends_with("osu!.exe")),
            GameClient::Lazer => linux_game_state(|comm| comm == "osu!" || comm == "osu-lazer"),
        }
    }
}

/// 判断某个 osu! 客户端当前是否正在运行。
///
/// 旧接口：只有确认在运行才返回 `true`，`Unknown` 与 `Stopped` 都是 `false`。
pub fn game_process_running(client: &str) -> bool {
    game_process_state(client) == ProcessState::Running
}

/// 判断 OBS Studio 是否正在运行
#[cfg(not(windows))]
pub fn obs_process_running() -> bool {
    any_process(|comm| comm == "obs")
}

/// 在 `/proc` 中按 comm 匹配客户端进程。
#[cfg(not(windows))]
fn linux_game_state(predicate: impl Fn(&str) -> bool) -> ProcessState {
    linux_game_state_in(Path::new("/proc"), predicate)
}

/// 同 [`linux_game_state`]，但扫描给定目录（参数化后可用假目录做不依赖真实
/// `/proc` 的单测）。枚举失败（含迭代中途出错）与 comm 非「不存在」的读取
/// 失败都是探测失效，返回 `Unknown` 而不是误报「未运行」；单个 comm 缺失
/// （进程恰在扫描间隙退出，NotFound）视为无匹配跳过。
#[cfg(not(windows))]
fn linux_game_state_in(proc_dir: &Path, predicate: impl Fn(&str) -> bool) -> ProcessState {
    let mut entries = match fs::read_dir(proc_dir) {
        Ok(entries) => entries,
        Err(_) => return ProcessState::Unknown,
    };
    loop {
        let entry = match entries.next() {
            Some(Ok(entry)) => entry,
            Some(Err(_)) => return ProcessState::Unknown,
            None => return ProcessState::Stopped,
        };
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.parse::<u32>().is_ok())
        {
            continue;
        }
        match fs::read_to_string(entry.path().join("comm")) {
            Ok(comm) => {
                if predicate(&comm.trim().to_ascii_lowercase()) {
                    return ProcessState::Running;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return ProcessState::Unknown,
        }
    }
}

/// 遍历 `/proc` 的进程名（comm，统一小写），命中即返回 `true`。
#[cfg(not(windows))]
fn any_process(predicate: impl Fn(&str) -> bool) -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if predicate(&comm.trim().to_ascii_lowercase()) {
            return true;
        }
    }
    false
}

/// Windows 下用 tasklist 按 IMAGENAME 过滤判断进程是否在运行。
///
/// 旧接口：只有确认进程存在才返回 `true`，探测失败同样返回 `false`。
///
/// 必须用 `/FO CSV`：表格格式的镜像名列固定 25 字符宽，超长进程名（如
/// `OpenTabletDriver.Daemon.exe`）会被截断导致永远匹配失败；CSV 会输出完整名。
#[cfg(windows)]
pub fn windows_tasklist_running(image_name: &str) -> bool {
    windows_tasklist_state(image_name) == Some(true)
}

/// tasklist 探测内核：`Some(false)` 是 tasklist 正常执行且镜像名不存在，
/// `None` 表示 tasklist 本身失败（非零退出码或启动失败，结果不明），调用方可
/// 据此区分「未运行」与「无法判断」。
#[cfg(windows)]
fn windows_tasklist_state(image_name: &str) -> Option<bool> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("tasklist")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "/FI",
            &format!("IMAGENAME eq {image_name}"),
            "/NH",
            "/FO",
            "CSV",
        ])
        .output()
        .ok()
        // 非零退出码（如过滤条件非法）说明探测本身失败，空输出不能当「未运行」。
        .filter(|output| output.status.success())
        .map(|output| tasklist_csv_has_image(&String::from_utf8_lossy(&output.stdout), image_name))
}

/// tasklist 探测结果到进程状态的映射：`None`（tasklist 本身失败）只能按
/// `Unknown` 处理，不能冒充「未运行」。
#[cfg(any(windows, test))]
fn tasklist_process_state(state: Option<bool>) -> ProcessState {
    match state {
        Some(true) => ProcessState::Running,
        Some(false) => ProcessState::Stopped,
        None => ProcessState::Unknown,
    }
}

/// 解析 tasklist CSV 输出：命中行以带引号的完整镜像名开头，无匹配时只有
/// INFO 提示行。
#[cfg(any(windows, test))]
fn tasklist_csv_has_image(stdout: &str, image_name: &str) -> bool {
    let prefix = format!("\"{}\"", image_name.to_ascii_lowercase());
    stdout
        .lines()
        .any(|line| line.trim_start().to_ascii_lowercase().starts_with(&prefix))
}

/// 读取以 NUL 结尾的 UTF-16 名称。
#[cfg(any(windows, test))]
fn wide_image_name(wide: &[u16]) -> String {
    let length = wide
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..length])
}

/// 枚举全部镜像名为 `osu!.exe` 的进程并读取完整镜像路径。返回 `None` 表示
/// 枚举失效（快照/遍历失败）或某个同名进程的镜像路径读不出来——目标进程可能
/// 恰在其中，静默丢弃会误判 `Stopped`——与「无同名进程」（空列表）区分，调用
/// 方据此只能给出 `Unknown`。
#[cfg(windows)]
fn windows_osu_image_paths() -> Option<Vec<PathBuf>> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: 快照句柄在所有返回路径上关闭；PROCESSENTRY32W 按约定先写 dwSize。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(snapshot, &mut entry) } == 0 {
        unsafe { CloseHandle(snapshot) };
        return None;
    }
    let mut paths = Vec::new();
    loop {
        if wide_image_name(&entry.szExeFile).eq_ignore_ascii_case("osu!.exe") {
            // 同名进程读不出镜像路径时归属不明，整体按枚举失效处理。
            let Some(path) = process_image_path(entry.th32ProcessID) else {
                unsafe { CloseHandle(snapshot) };
                return None;
            };
            paths.push(path);
        }
        if unsafe { Process32NextW(snapshot, &mut entry) } != 0 {
            continue;
        }
        // GetLastError 必须紧跟失败的 Process32NextW：只有 ERROR_NO_MORE_FILES
        // 是正常遍历结束，其他错误说明枚举失效，不能当作「无同名进程」。
        if unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
            unsafe { CloseHandle(snapshot) };
            return None;
        }
        break;
    }
    unsafe { CloseHandle(snapshot) };
    Some(paths)
}

/// OpenProcess 后查询进程完整镜像路径（`PROCESS_NAME_WIN32` 得到盘符路径而
/// 非设备路径）。句柄打不开（权限不足、进程恰已退出）或查询失败时返回
/// `None`，该进程归为无法识别。
#[cfg(windows)]
fn process_image_path(pid: u32) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    // SAFETY: 句柄仅在本函数内使用，无论查询成败都立即关闭。
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let filled = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut length)
    };
    unsafe { CloseHandle(handle) };
    if filled == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buffer[..length as usize],
    )))
}

/// 按 `/proc` 的 cmdline 全文匹配（等价 `pgrep -f`）。OpenTabletDriver 等
/// 以 dotnet／AppImage 方式启动时 comm 会被内核截断，只能靠命令行识别。
#[cfg(not(windows))]
pub fn unix_cmdline_running(needle: &str) -> bool {
    let needle = needle.to_ascii_lowercase();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if text.to_ascii_lowercase().contains(&needle) {
            return true;
        }
    }
    false
}

/// 跨平台进程探测的三态版本：`Running`／`Stopped` 只在探测本身成功时给出；
/// `Unknown` 表示探测手段失败（Windows tasklist 执行失败，类 Unix `/proc`
/// 枚举失效或进程名读不出），此时目标可能正在运行，调用方应保守处理。
pub fn named_process_state(windows_name: &str, unix_name: &str) -> ProcessState {
    #[cfg(windows)]
    {
        let _ = unix_name;
        tasklist_process_state(windows_tasklist_state(windows_name))
    }
    #[cfg(not(windows))]
    {
        let _ = windows_name;
        let name = unix_name.to_ascii_lowercase();
        linux_game_state_in(Path::new("/proc"), move |comm| comm == name)
    }
}

/// 跨平台进程检测：Windows 用 tasklist 按 IMAGENAME 查，其他平台按 `/proc` comm 精确匹配。
///
/// 旧 bool 接口：只有确认在运行才返回 `true`，探测失败同样按「未运行」处理；
/// 需要区分「未运行」与「无法判断」时用 [`named_process_state`]。
pub fn named_process_running(windows_name: &str, unix_name: &str) -> bool {
    named_process_state(windows_name, unix_name) == ProcessState::Running
}

/// 提权路径从根到叶都必须由 root 独占写权限。组成员身份不能作为信任依据。
#[cfg(any(not(windows), test))]
fn root_controlled(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
}

/// 只用于固定的系统路径。逐层检查原始路径，禁止经过软链接或可写祖先。
#[cfg(not(windows))]
pub fn validate_trusted_program(path: &Path) -> crate::error::CommandResult<()> {
    use crate::error::CommandError;
    use std::os::unix::fs::MetadataExt;
    let invalid = |segment: &Path| {
        CommandError::new(
            "TOSU_ELEVATION_ENV_INVALID",
            format!(
                "无法安全提权：{} 必须由 root 所有，不允许组或其他用户写入、符号链接或不可执行的程序。请使用系统安装的 tosu，或自行启动后连接。",
                segment.display()
            ),
        )
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(invalid(path));
    }
    for segment in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(segment).map_err(|_| invalid(segment))?;
        let valid_type = if segment == path {
            meta.is_file() && meta.mode() & 0o111 != 0
        } else {
            meta.is_dir()
        };
        if !valid_type || !root_controlled(meta.uid(), meta.mode()) {
            return Err(invalid(segment));
        }
    }
    Ok(())
}

/// 固定系统解释器通常是 python3 -> python3.X，只接受同目录中的实际解释器。
#[cfg(not(windows))]
pub fn tosu_watchdog_python() -> crate::error::CommandResult<PathBuf> {
    let missing = || {
        crate::error::CommandError::new(
            "TOSU_ELEVATION_UNAVAILABLE",
            "Linux 托管 tosu 需要系统 Python 3（/usr/bin/python3），也可自行启动 tosu 后连接。",
        )
    };
    let python = Path::new("/usr/bin/python3")
        .canonicalize()
        .map_err(|_| missing())?;
    if python.parent() != Some(Path::new("/usr/bin"))
        || !python
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name == "python3"
                    || name
                        .strip_prefix("python3.")
                        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            })
    {
        return Err(missing());
    }
    validate_trusted_program(&python)?;
    Ok(python)
}

/// 在用户 PATH 中查找命令（仅类 Unix；Windows 返回 `None`）。
pub fn find_in_path(command: &str) -> Option<PathBuf> {
    #[cfg(not(windows))]
    {
        let path = env::var_os("PATH")?;
        env::split_paths(&path)
            .map(|dir| dir.join(command))
            .find(|candidate| candidate.is_file())
    }
    #[cfg(windows)]
    {
        // Windows 同样执行查找：与类 Unix 的差异在于还需按 PATHEXT 补全扩展名。
        // 按真实 shell 语义扫描进程 PATH:先试原名(可能已带扩展),
        // 再按 PATHEXT(.EXE/.CMD/.BAT…)逐个拼接。
        let exts: Vec<String> = env::var("PATHEXT")
            .map(|v| v.split(';').map(str::to_string).collect())
            .unwrap_or_else(|_| vec![".exe".into(), ".cmd".into(), ".bat".into()]);
        if let Some(path) = env::var_os("PATH") {
            for dir in env::split_paths(&path) {
                let direct = dir.join(command);
                if direct.is_file() {
                    return Some(direct);
                }
                for ext in &exts {
                    let candidate = dir.join(format!("{command}{ext}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }
}

/// AppImage 运行时（AppRun）会把内置库目录注入动态链接器变量（`LD_LIBRARY_PATH`，
/// 偶有 `LD_PRELOAD`／`LD_AUDIT`），并原样继承给 OPP 派生的所有子进程：系统程序
/// （如 `xdg-open` → `kde-open`）会混载 AppImage 内置库与系统库，符号不匹配时直接
/// 崩溃——SteamOS 上 OAuth 授权因此打不开浏览器（issue #51）。opener 插件在内部
/// 派生进程、无法逐点注入环境，只能在启动早期从自身环境中把指向 `APPDIR` 的注入
/// 剥离。此刻 OPP 自身的符号解析已完成，内置库之间另有 linuxdeploy 写入的
/// `$ORIGIN` 相对 RUNPATH 兜底；剥离后子进程（xdg-open、danser、tosu、ffmpeg 等）
/// 回到纯净的系统库解析环境。非 AppImage 运行（dev、deb）不会设置 `APPDIR`，
/// 本函数不做任何事，用户自行设置的同名变量不受影响。
pub fn strip_appimage_loader_env() {
    #[cfg(target_os = "linux")]
    {
        let Some(raw) = env::var_os("APPDIR") else {
            return;
        };
        // AppRun 写入的条目与 APPDIR 逐字一致，按文本前缀比对即可。
        let appdir = raw.to_string_lossy().trim_end_matches('/').to_string();
        if let Some(current) = env::var_os("LD_LIBRARY_PATH") {
            match library_path_without_appdir(&current.to_string_lossy(), &appdir) {
                Some(filtered) => {
                    // SAFETY: 仅在应用启动主线程、Tauri 运行时与其他线程拉起前调用。
                    unsafe { env::set_var("LD_LIBRARY_PATH", filtered) };
                }
                None => unsafe { env::remove_var("LD_LIBRARY_PATH") },
            }
        }
        for name in ["LD_PRELOAD", "LD_AUDIT"] {
            if env::var_os(name)
                .is_some_and(|value| references_appdir(&value.to_string_lossy(), &appdir))
            {
                // SAFETY: 同上。
                unsafe { env::remove_var(name) };
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {}
}

/// 从 `LD_LIBRARY_PATH` 的冒号分隔条目中剔除指向 `appdir` 的条目，保留用户原有
/// 条目；全部被剔除时返回 `None`（应删除该变量而不是留空）。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn library_path_without_appdir(value: &str, appdir: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let kept: Vec<&str> = value
        .split(':')
        .filter(|entry| !entry_under_appdir(entry, appdir))
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(":"))
    }
}

/// 判断单个 `LD_LIBRARY_PATH` 条目是否就是 `appdir` 或其子路径。
/// 空条目（ld.so 视为当前目录）不属于 AppImage 注入，应保留原语义。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn entry_under_appdir(entry: &str, appdir: &str) -> bool {
    let entry = entry.trim_end_matches('/');
    !entry.is_empty() && (entry == appdir || entry.starts_with(&format!("{appdir}/")))
}

/// `LD_PRELOAD`／`LD_AUDIT` 是空格／冒号分隔的库名或路径混合列表，无法像库路径
/// 那样逐条解析；只要文本中出现 APPDIR 路径即整体视为 AppImage 注入并删除。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn references_appdir(value: &str, appdir: &str) -> bool {
    value.contains(appdir)
}

/// 在系统文件管理器中定位（尽量选中）给定文件或目录：Windows 走 `explorer.exe
/// /select,`；类 Unix 经 freedesktop FileManager1 D-Bus 接口打开并选中文件，桌面
/// 不支持时回退 `xdg-open` 打开所在目录。
pub fn reveal_path(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .args(["/select,", &path.to_string_lossy()])
            .creation_flags(0x0800_0000)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let located = std::process::Command::new("dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
                &format!("array:string:file://{}", path.display()),
                "string:",
            ])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if located {
            return Ok(());
        }
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or_else(|| Path::new("/"))
        };
        std::process::Command::new("xdg-open").arg(target).spawn()?;
        Ok(())
    }
}

/// danser-go 在类 Unix 上把 settings 存在 XDG 配置目录（`~/.config/danser`），而非
/// 可执行文件旁边。Windows 沿用可执行文件目录的旧逻辑。
#[cfg(not(windows))]
pub fn danser_config_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".config")))
        .map(|config| config.join("danser"))
}

/// 在类 Unix 系统按进程名（comm）精确匹配判断是否运行中。
#[cfg(not(windows))]
pub fn unix_process_running(name: &str) -> bool {
    !unix_process_ids(name).is_empty()
}

/// tosu 进程状态三态（跨平台）：Windows 走 tasklist 的 `tosu.exe` 探测，类 Unix
/// 与 [`tosu_process_ids`] 同口径识别，但 `/proc` 枚举失败、遍历出错或任一进程
/// 的 comm/cmdline 读不出时返回 `Unknown` 而不是误报「未运行」；确认无匹配才
/// `Stopped`。
pub fn tosu_process_state() -> ProcessState {
    #[cfg(windows)]
    {
        tasklist_process_state(windows_tasklist_state("tosu.exe"))
    }
    #[cfg(not(windows))]
    {
        tosu_process_state_in(Path::new("/proc"))
    }
}

/// tosu 的进程识别：comm 为 `tosu`，或 comm 含 `mainthread` 且 cmdline 含
/// `tosu`（tosu 的 Node 运行时启动后会把进程名改为 `MainThread`，内核截断后
/// 可能是 `node-MainThread`；后者排除同样带 tosu 字样的看门狗 bash）。返回
/// `None` 表示 comm/cmdline 读不出来、无法下结论（目标可能恰在其中）；
/// NotFound 视为进程恰在扫描间隙退出，按「不是」处理。
#[cfg(not(windows))]
fn tosu_process_matches(entry: &fs::DirEntry) -> Option<bool> {
    let comm = match fs::read_to_string(entry.path().join("comm")) {
        Ok(comm) => comm.trim().to_ascii_lowercase(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    if comm == "tosu" {
        return Some(true);
    }
    if !comm.contains("mainthread") {
        return Some(false);
    }
    match fs::read(entry.path().join("cmdline")) {
        Ok(bytes) => Some(
            String::from_utf8_lossy(&bytes)
                .to_ascii_lowercase()
                .contains("tosu"),
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// 同 [`tosu_process_state`] 的类 Unix 分支，但扫描给定目录（参数化后可用假
/// 目录做不依赖真实 `/proc` 的单测）。
#[cfg(not(windows))]
fn tosu_process_state_in(proc_dir: &Path) -> ProcessState {
    let mut entries = match fs::read_dir(proc_dir) {
        Ok(entries) => entries,
        Err(_) => return ProcessState::Unknown,
    };
    loop {
        let entry = match entries.next() {
            Some(Ok(entry)) => entry,
            Some(Err(_)) => return ProcessState::Unknown,
            None => return ProcessState::Stopped,
        };
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.parse::<u32>().is_ok())
        {
            continue;
        }
        match tosu_process_matches(&entry) {
            Some(true) => return ProcessState::Running,
            Some(false) => continue,
            None => return ProcessState::Unknown,
        }
    }
}

/// tosu 的 PID 列表。读不到的进程一律跳过；需要区分「无实例」与「探测失效」
/// 时用 [`tosu_process_state`]。
#[cfg(not(windows))]
pub fn tosu_process_ids() -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        if tosu_process_matches(&entry) == Some(true) {
            pids.push(pid);
        }
    }
    pids
}

/// 找出进程名（comm）等于 `name` 的 PID，name 为空时返回空。用于检测运行状态
#[cfg(not(windows))]
pub fn unix_process_ids(name: &str) -> Vec<u32> {
    let name = name.to_ascii_lowercase();
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if comm.trim().eq_ignore_ascii_case(&name) {
            pids.push(pid);
        }
    }
    pids
}

#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    /// 当前操作系统。
    pub os: &'static str,
    /// 显示器伽马调节（依赖 Windows GDI）。
    pub display_gamma: bool,
    /// `.osz` / `.osk` 文件关联（依赖 Windows 注册表）。
    pub file_association: bool,
}

/// 汇总当前平台的能力开关；前端据此隐藏不支持的入口（如 Linux 下的伽马调节）。
pub fn capabilities() -> Capabilities {
    Capabilities {
        os: current_os(),
        display_gamma: cfg!(windows),
        file_association: cfg!(windows),
    }
}

// ---- Windows 注册表探测 ------

/// 扫描 Windows 卸载注册表（HKCU/HKLM 各自的 Uninstall 与 WOW6432Node 两个
/// 视图），以 `DisplayName` 匹配目标程序并返回其安装目录。
#[cfg(windows)]
fn registry_install(matches_name: impl Fn(&str) -> bool) -> Option<PathBuf> {
    use winreg::{
        RegKey,
        enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE},
    };

    const KEYS: [&str; 2] = [
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];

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
                if !matches_name(&display_name) {
                    continue;
                }
                if let Ok(path) = subkey.get_value::<String, _>("InstallLocation")
                    && !path.trim().is_empty()
                {
                    return Some(PathBuf::from(path.trim().trim_matches('"')));
                }
                // osu! 的卸载项常不写 InstallLocation，路径只在 UninstallString
                // （如 `D:\osu!\osu!.exe -uninstall`）里，取可执行文件所在目录。
                if let Some(directory) = subkey
                    .get_value::<String, _>("UninstallString")
                    .ok()
                    .and_then(|value| uninstall_string_exe(&value))
                    .and_then(|exe| exe.parent().map(Path::to_path_buf))
                {
                    return Some(directory);
                }
            }
        }
    }
    None
}

/// 从 `UninstallString` 提取可执行文件路径：兼容带引号
/// （`"C:\dir\osu!.exe" -uninstall`）与不带引号（`D:\osu!\osu!.exe -uninstall`，
/// 目录含空格也正确）两种写法。
#[cfg(windows)]
fn uninstall_string_exe(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    let exe = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        let position = trimmed.to_ascii_lowercase().find(".exe")?;
        &trimmed[..position + ".exe".len()]
    };
    let path = PathBuf::from(exe.trim());
    (!path.as_os_str().is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_path_keeps_user_entries_and_drops_appdir_ones() {
        let appdir = "/tmp/.mount_OPPxYz";
        let value = format!("{appdir}/usr/lib:/opt/custom/lib:{appdir}");
        assert_eq!(
            library_path_without_appdir(&value, appdir),
            Some("/opt/custom/lib".to_string())
        );
    }

    #[test]
    fn library_path_removed_when_only_appdir_entries_remain() {
        let appdir = "/tmp/.mount_OPPxYz";
        assert_eq!(
            library_path_without_appdir("/tmp/.mount_OPPxYz/usr/lib", appdir),
            None
        );
        // 原值为空同样应删除变量，而不是保留空串。
        assert_eq!(library_path_without_appdir("", appdir), None);
    }

    #[test]
    fn library_path_prefix_must_align_on_path_component() {
        let appdir = "/tmp/.mount_OPP";
        // 前缀相似但不在 APPDIR 之下的目录不能被误删。
        assert_eq!(
            library_path_without_appdir("/tmp/.mount_OPPBACKUP/lib", appdir),
            Some("/tmp/.mount_OPPBACKUP/lib".to_string())
        );
        // 条目末尾多余的斜杠仍视为 APPDIR 注入；空条目（当前目录语义）保留。
        assert_eq!(
            library_path_without_appdir("/tmp/.mount_OPP/usr/lib/:", appdir),
            Some(String::new())
        );
    }

    #[test]
    fn preload_vars_detected_only_when_appdir_referenced() {
        let appdir = "/tmp/.mount_OPPxYz";
        assert!(references_appdir(
            "/tmp/.mount_OPPxYz/usr/lib/libpreload.so",
            appdir
        ));
        assert!(!references_appdir("mangohud.so", appdir));
    }

    #[test]
    fn elevation_excludes_user_owned_and_shared_writable_components() {
        assert!(root_controlled(0, 0o755));
        assert!(!root_controlled(1000, 0o555));
        assert!(!root_controlled(0, 0o775));
        assert!(!root_controlled(0, 0o757));
        assert!(!root_controlled(0, 0o1777));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn elevation_rejects_relative_paths_links_and_writable_ancestors() {
        assert!(validate_trusted_program(Path::new("tosu")).is_err());
        assert!(validate_trusted_program(Path::new("/usr/bin/../bin/true")).is_err());
        assert!(validate_trusted_program(Path::new("/proc/self/exe")).is_err());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tosu");
        std::os::unix::fs::symlink("/usr/bin/true", &file).unwrap();
        assert!(validate_trusted_program(&file).is_err());
    }

    #[test]
    fn game_state_is_unknown_for_unrecognized_clients() {
        assert_eq!(game_process_state("unknown"), ProcessState::Unknown);
        assert_eq!(game_process_state(""), ProcessState::Unknown);
        // 旧 bool 接口对不确定一律按“未运行”处理。
        assert!(!game_process_running("unknown"));
    }

    #[test]
    fn install_markers_classify_client_directories() {
        let lazer: &[&str] = &["osu!.deps.json", "sq.version"];
        assert_eq!(
            classify_markers(|marker| lazer.contains(&marker)),
            Some(GameClient::Lazer)
        );
        let stable: &[&str] = &["Songs"];
        assert_eq!(
            classify_markers(|marker| stable.contains(&marker)),
            Some(GameClient::Stable)
        );
        // 任一特征都不存在时无法归属；lazer 与 stable 特征同时出现按 lazer 归属。
        assert_eq!(classify_markers(|_| false), None);
        let both: &[&str] = &["osu!.dll", "osu!.db"];
        assert_eq!(
            classify_markers(|marker| both.contains(&marker)),
            Some(GameClient::Lazer)
        );
    }

    #[test]
    fn classifications_aggregate_into_process_state() {
        // 枚举确认不存在同名进程：唯一允许断言 Stopped 的情形。
        assert_eq!(
            state_from_classifications(GameClient::Stable, &[]),
            ProcessState::Stopped
        );
        // 命中本客户端即 Running，即便夹着无法归属的进程。
        assert_eq!(
            state_from_classifications(GameClient::Lazer, &[None, Some(GameClient::Lazer)]),
            ProcessState::Running
        );
        // 只剩无法归属或其他客户端的进程：可能就是目标客户端，也可能是别人。
        assert_eq!(
            state_from_classifications(GameClient::Lazer, &[None]),
            ProcessState::Unknown
        );
        assert_eq!(
            state_from_classifications(GameClient::Stable, &[Some(GameClient::Lazer)]),
            ProcessState::Unknown
        );
    }

    #[test]
    fn image_path_failures_never_report_stopped() {
        // 枚举失效（含某个同名进程的镜像路径读不出）映射为 None：结果不明。
        assert_eq!(
            state_from_image_paths(GameClient::Stable, None, |_| None),
            ProcessState::Unknown
        );
        // 路径可读但父目录特征两不匹配：同样不得断言 Stopped。
        let path = [PathBuf::from("C:/somewhere/osu!.exe")];
        assert_eq!(
            state_from_image_paths(GameClient::Lazer, Some(path.as_slice()), |_| None),
            ProcessState::Unknown
        );
        // 唯一允许 Stopped 的仍是「确认无同名进程」（空列表）。
        assert_eq!(
            state_from_image_paths(GameClient::Stable, Some(&[]), |_| None),
            ProcessState::Stopped
        );
        // 可归属时仍正常给出 Running。
        assert_eq!(
            state_from_image_paths(GameClient::Lazer, Some(path.as_slice()), |dir| {
                (dir.to_string_lossy() == "C:/somewhere").then_some(GameClient::Lazer)
            }),
            ProcessState::Running
        );
    }

    #[test]
    fn tasklist_csv_matches_full_image_name_only() {
        let rows = "\"svchost.exe\",\"1234\",\"Services\",\"0\",\"12,345 K\"\r\n";
        assert!(tasklist_csv_has_image(rows, "svchost.exe"));
        // 前缀相似的镜像名不得误报；无匹配时只有 INFO 提示行。
        assert!(!tasklist_csv_has_image(rows, "svcho.exe"));
        assert!(!tasklist_csv_has_image(
            "INFO: No tasks are running which match the specified criteria.\r\n",
            "svchost.exe"
        ));
        // 超过 25 字符的镜像名在 CSV 中不被截断。
        let long = "\"OpenTabletDriver.Daemon.exe\",\"999\",\"Console\",\"1\",\"10,000 K\"\r\n";
        assert!(tasklist_csv_has_image(long, "OpenTabletDriver.Daemon.exe"));
        assert!(!tasklist_csv_has_image(long, "OpenTabletDriver.Daemo"));
    }

    #[test]
    fn tasklist_failure_maps_to_unknown_not_stopped() {
        assert_eq!(tasklist_process_state(Some(true)), ProcessState::Running);
        assert_eq!(tasklist_process_state(Some(false)), ProcessState::Stopped);
        // tasklist 本身失败（None）不得冒充「未运行」。
        assert_eq!(tasklist_process_state(None), ProcessState::Unknown);
    }

    #[test]
    fn wide_image_name_decodes_up_to_terminator() {
        let mut entry = [0u16; 260];
        for (index, unit) in "OSU!.EXE".encode_utf16().enumerate() {
            entry[index] = unit;
        }
        assert_eq!(wide_image_name(&entry), "OSU!.EXE");
        assert!(wide_image_name(&entry).eq_ignore_ascii_case("osu!.exe"));
        let empty = [0u16; 260];
        assert_eq!(wide_image_name(&empty), "");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_game_state_scans_fake_proc_dir() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("42")).unwrap();
        fs::write(dir.path().join("42/comm"), "osu!\n").unwrap();
        fs::create_dir_all(dir.path().join("43")).unwrap();
        fs::write(dir.path().join("43/comm"), "systemd\n").unwrap();
        // 非数字目录（self 之类）跳过。
        fs::create_dir_all(dir.path().join("self")).unwrap();
        assert_eq!(
            linux_game_state_in(dir.path(), |comm| comm == "osu!"),
            ProcessState::Running
        );
        assert_eq!(
            linux_game_state_in(dir.path(), |comm| comm == "no-such"),
            ProcessState::Stopped
        );

        // comm 缺失（进程恰在扫描间隙退出，NotFound）跳过，不影响结论。
        fs::create_dir_all(dir.path().join("44")).unwrap();
        assert_eq!(
            linux_game_state_in(dir.path(), |comm| comm == "no-such"),
            ProcessState::Stopped
        );

        // comm 非 NotFound 的读取失败（此处为目录）意味着探测失效，不得报 Stopped。
        fs::create_dir_all(dir.path().join("45/comm")).unwrap();
        assert_eq!(
            linux_game_state_in(dir.path(), |comm| comm == "no-such"),
            ProcessState::Unknown
        );

        // 枚举失败同理。
        assert_eq!(
            linux_game_state_in(&dir.path().join("missing"), |_| true),
            ProcessState::Unknown
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tosu_state_scans_fake_proc_dir() {
        let write_proc = |dir: &Path, name: &str, files: &[(&str, &str)]| {
            fs::create_dir_all(dir.join(name)).unwrap();
            for (file, content) in files {
                fs::write(dir.join(name).join(file), content).unwrap();
            }
        };

        // 确认无匹配才 Stopped：其他应用改名后的 mainthread 进程、comm 缺失
        // （扫描间隙退出）与非数字目录都不构成命中。
        let dir = tempfile::tempdir().unwrap();
        write_proc(dir.path(), "7", &[("comm", "systemd\n")]);
        write_proc(
            dir.path(),
            "8",
            &[
                ("comm", "node-MainThread\n"),
                ("cmdline", "node\x00/opt/other/app.js\x00"),
            ],
        );
        write_proc(dir.path(), "9", &[]);
        write_proc(dir.path(), "self", &[]);
        assert_eq!(tosu_process_state_in(dir.path()), ProcessState::Stopped);

        // comm 直接是 tosu，或 mainthread 且 cmdline 含 tosu：Running。
        let dir = tempfile::tempdir().unwrap();
        write_proc(dir.path(), "10", &[("comm", "tosu\n")]);
        assert_eq!(tosu_process_state_in(dir.path()), ProcessState::Running);
        let dir = tempfile::tempdir().unwrap();
        write_proc(
            dir.path(),
            "11",
            &[
                ("comm", "node-MainThread\n"),
                ("cmdline", "node\x00/opt/tosu/index.js\x00"),
            ],
        );
        assert_eq!(tosu_process_state_in(dir.path()), ProcessState::Running);

        // comm 读不出（目录占位）是探测失效，不得报 Stopped。
        let dir = tempfile::tempdir().unwrap();
        write_proc(dir.path(), "12", &[("comm", "systemd\n")]);
        fs::create_dir_all(dir.path().join("13/comm")).unwrap();
        assert_eq!(tosu_process_state_in(dir.path()), ProcessState::Unknown);

        // mainthread 进程的 cmdline 读不出同理：无法排除目标。
        let dir = tempfile::tempdir().unwrap();
        write_proc(dir.path(), "14", &[("comm", "node-MainThread\n")]);
        fs::create_dir_all(dir.path().join("14/cmdline")).unwrap();
        assert_eq!(tosu_process_state_in(dir.path()), ProcessState::Unknown);

        // 枚举失败同理。
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            tosu_process_state_in(&dir.path().join("missing")),
            ProcessState::Unknown
        );
    }
}
