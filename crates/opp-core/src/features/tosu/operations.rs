//! tosu 的操作入口：状态查询、路径配置与进程启停，供宿主命令层与 HTTP 接口共用。
use std::path::PathBuf;

use crate::{
    domain::AppSettings,
    error::{CommandError, CommandResult},
};

use super::{
    models::{self, TosuLogEntry, TosuStatus},
    service,
};

pub(crate) fn settings(core: &crate::Core) -> CommandResult<AppSettings> {
    core.store.settings_snapshot()
}

/// 以 GET `/json/v2` 探测 API 是否可达：请求成功（任意状态码）即算可达。
pub(crate) async fn api_reachable(base: &str) -> bool {
    let Ok(base) = service::normalize_base_url(base) else {
        return false;
    };
    reqwest::Client::new()
        .get(format!("{base}/json/v2"))
        .send()
        .await
        .is_ok()
}

/// Linux 的托管路径与实际启动逻辑保持一致，外部实例仍由 API 和进程探测发现。
fn current_status(core: &crate::Core, settings: &AppSettings, api_reachable: bool) -> TosuStatus {
    #[cfg(not(windows))]
    let (installed, executable_path) = {
        let path = service::managed_tosu_path()
            .ok()
            .map(|path| path.display().to_string());
        (path.is_some(), path)
    };
    #[cfg(windows)]
    let (installed, executable_path) = {
        let configured_valid = settings.tosu_executable_path.as_ref().is_some_and(|path| {
            service::validate_executable(PathBuf::from(path).as_path()).is_ok()
        });
        (configured_valid, settings.tosu_executable_path.clone())
    };
    let owned_by_opp = service::is_owned_running(&core.tosu);
    let lyrics_configured_valid =
        settings
            .tosu_lyrics_executable_path
            .as_ref()
            .is_some_and(|path| {
                service::validate_lyrics_executable(PathBuf::from(path).as_path()).is_ok()
            });
    // Linux：PATH 中能找到 tosu-proxy 即视为已安装，显示时也回退到 PATH 解析出的
    // 绝对路径（与 tosu 自身一致）。
    #[cfg(not(windows))]
    let (lyrics_installed, lyrics_executable_path) = {
        let from_path = crate::infrastructure::platform::find_in_path("tosu-proxy")
            .map(|path| path.display().to_string());
        (
            lyrics_configured_valid || from_path.is_some(),
            settings.tosu_lyrics_executable_path.clone().or(from_path),
        )
    };
    #[cfg(windows)]
    let (lyrics_installed, lyrics_executable_path) = (
        lyrics_configured_valid,
        settings.tosu_lyrics_executable_path.clone(),
    );
    TosuStatus {
        installed,
        executable_path,
        api_base_url: settings.tosu_api_base_url.clone(),
        api_reachable,
        running: owned_by_opp || service::process_running() || api_reachable,
        owned_by_opp,
        dashboard_url: settings.tosu_api_base_url.clone(),
        last_error: service::last_error(&core.tosu),
        lyrics: models::TosuLyricsStatus {
            installed: lyrics_installed,
            executable_path: lyrics_executable_path,
            running: service::is_lyrics_owned_running(&core.tosu)
                || service::lyrics_process_running(),
            owned_by_opp: service::is_lyrics_owned_running(&core.tosu),
            proxy_url: "http://127.0.0.1:41280/lyrics/".into(),
        },
    }
}

/// API 可达时顺带拉起实时 WebSocket 连接，保证状态页一打开就有数据流。
pub async fn get_tosu_status(core: &crate::Core) -> CommandResult<TosuStatus> {
    let settings = settings(core)?;
    let reachable = api_reachable(&settings.tosu_api_base_url).await;
    if reachable {
        service::ensure_live_connection(core.tosu.clone(), settings.tosu_api_base_url.clone());
    }
    Ok(current_status(core, &settings, reachable))
}

/// 返回内存中保留的最近日志（条数上限见 service 模块）。
pub fn get_tosu_logs(core: &crate::Core) -> CommandResult<Vec<TosuLogEntry>> {
    Ok(service::logs(&core.tosu))
}

/// 校验并持久化 tosu 路径（保存规范化绝对路径），返回最新状态。
pub fn set_tosu_executable(core: &crate::Core, path: String) -> CommandResult<TosuStatus> {
    let executable = service::validate_executable(PathBuf::from(path).as_path())?;
    let saved = executable.display().to_string();
    core.store
        .update(|persisted| persisted.settings.tosu_executable_path = Some(saved))?;
    let settings = settings(core)?;
    Ok(current_status(core, &settings, false))
}

/// 校验并持久化 tosu-lyrics 代理路径，返回最新状态。
pub fn set_tosu_lyrics_executable(core: &crate::Core, path: String) -> CommandResult<TosuStatus> {
    let executable = service::validate_lyrics_executable(PathBuf::from(path).as_path())?;
    let saved = executable.display().to_string();
    core.store
        .update(|persisted| persisted.settings.tosu_lyrics_executable_path = Some(saved))?;
    let settings = settings(core)?;
    Ok(current_status(core, &settings, false))
}

/// 停止 OPP 托管的 tosu 子进程；外部启动的实例不受影响。
pub async fn stop_tosu(core: &crate::Core) -> CommandResult<()> {
    // 回收托管子进程时避免阻塞 UI。
    let runtime = core.tosu.clone();
    crate::runtime::spawn_blocking(move || service::stop(&runtime))
        .await
        .map_err(|_| CommandError::new("TOSU_STOP_FAILED", "终止 tosu 的任务异常退出"))?
}
