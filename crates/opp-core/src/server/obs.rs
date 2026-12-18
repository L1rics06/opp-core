//! OBS WebSocket 接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::error::CommandResult;
use crate::features::obs;
use crate::infrastructure::logging::{finish_span, global};
use crate::infrastructure::tasks;

use super::{ApiError, ApiJson};

/// 请求体：OBS WebSocket 连接配置。
#[derive(Deserialize)]
pub struct ObsConnectionBody {
    pub websocket_url: String,
    pub password: Option<String>,
    pub selected_scene: Option<String>,
}

/// 在阻塞线程池中执行同步 OBS 操作，标签沿用 OPP 命令层的操作名。
async fn run_blocking<T: Send + 'static>(
    label: &'static str,
    operation: &'static str,
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tasks::blocking_io(label, move || {
        let span = global().map(|logger| logger.operation("obs.command", operation));
        finish_span(span, work())
    })
    .await?
}

/// 读取 OBS 综合状态（本次查询实测 WebSocket 握手结果）。
pub async fn get_status(State(core): State<Arc<Core>>) -> Result<Json<obs::ObsStatus>, ApiError> {
    Ok(Json(obs::get_obs_status(&core).await?))
}

/// 校验并保存 OBS WebSocket 连接配置，返回最新状态。
pub async fn save_connection(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ObsConnectionBody>,
) -> Result<Json<obs::ObsStatus>, ApiError> {
    Ok(Json(
        run_blocking("save_obs_connection", "save_obs_connection", move || {
            obs::save_obs_connection(
                &core,
                body.websocket_url,
                body.password,
                body.selected_scene,
            )
        })
        .await?,
    ))
}

/// 拉取 OBS 场景列表。
pub async fn get_scenes(State(core): State<Arc<Core>>) -> Result<Json<Vec<String>>, ApiError> {
    Ok(Json(obs::get_obs_scenes(&core).await?))
}

/// 刷新所选场景内全部浏览器源。
pub async fn refresh_selected(
    State(core): State<Arc<Core>>,
) -> Result<Json<obs::ObsRefreshResult>, ApiError> {
    Ok(Json(obs::refresh_selected_obs_scene(&core).await?))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};

    use crate::server::test_support::{json_request, response_json, test_router};

    // 其余 OBS 路由会读取系统凭据管理器或真实连接 OBS WebSocket，不做更多测试。

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::PUT, "/v1/obs/connection", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
