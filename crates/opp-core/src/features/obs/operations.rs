//! OBS 的操作入口：状态查询、连接配置与浏览器源刷新，供宿主命令层与 HTTP 接口共用。
use serde_json::{Value, json};

use crate::error::CommandResult;
use crate::features::tosu::operations::{api_reachable, settings};
use crate::features::tosu::service;

use super::{ObsRefreshResult, ObsStatus, open, refresh_selected, request, status, valid_url};

/// 读取 OBS 综合状态：本次查询实测 WebSocket 握手结果并更新运行时缓存。
pub async fn get_obs_status(core: &crate::Core) -> CommandResult<ObsStatus> {
    let result = match open(core).await {
        Ok(_) => status(core, true, None),
        Err(error) => status(core, false, Some(error.message)),
    }?;
    if let Ok(mut current) = core.obs.current.lock() {
        *current = result.clone();
    }
    Ok(result)
}

/// 校验并持久化 WebSocket 地址与所选场景，密码写入系统凭据管理器。
pub fn save_obs_connection(
    core: &crate::Core,
    websocket_url: String,
    password: Option<String>,
    selected_scene: Option<String>,
) -> CommandResult<ObsStatus> {
    let websocket_url = valid_url(&websocket_url)?;
    if let Some(password) = password {
        core.credentials
            .set_obs_websocket_password(password.trim())?;
    }
    core.store.update(|persisted| {
        persisted.settings.obs_websocket_url = websocket_url;
        persisted.settings.obs_selected_scene =
            selected_scene.filter(|scene| !scene.trim().is_empty());
    })?;
    status(core, false, None)
}

/// 拉取 OBS 场景列表（过滤编组场景）。
pub async fn get_obs_scenes(core: &crate::Core) -> CommandResult<Vec<String>> {
    let mut socket = open(core).await?;
    let data = request(&mut socket, "GetSceneList", json!({})).await?;
    Ok(data
        .get("scenes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|scene| {
            !scene
                .get("isGroup")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .filter_map(|scene| {
            scene
                .get("sceneName")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

/// 启动 tosu 并在后台等待 API 就绪（最多 15 秒），随后刷新选中的 OBS 浏览器源；
/// 超时只记录日志不报错。
pub fn start_managed_tosu(core: &std::sync::Arc<crate::Core>) -> CommandResult<()> {
    let settings = settings(core)?;
    core.ensure_active()?;
    service::start(core.tosu.clone(), &settings)?;
    let runtime = core.tosu.clone();
    let base = settings.tosu_api_base_url;
    let connection = core.clone();
    core.spawn_background(async move {
        for _ in 0..30 {
            if api_reachable(&base).await {
                match refresh_selected(&connection).await {
                    Ok(result) => service::log_system(&runtime, result.message),
                    Err(error) => service::log_system(
                        &runtime,
                        format!("OBS 浏览器源刷新失败：{}", error.message),
                    ),
                }
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        service::log_system(&runtime, "tosu 未在 15 秒内就绪，已跳过 OBS 浏览器源刷新");
    });
    Ok(())
}

/// 刷新所选场景内全部浏览器源。
pub async fn refresh_selected_obs_scene(core: &crate::Core) -> CommandResult<ObsRefreshResult> {
    refresh_selected(core).await
}
