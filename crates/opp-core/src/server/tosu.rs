//! tosu 接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::error::CommandResult;
use crate::features::tosu;
use crate::infrastructure::logging::{finish_span, global};
use crate::infrastructure::tasks;

use super::{ApiError, ApiJson};

/// 请求体：tosu 可执行文件路径。
#[derive(Deserialize)]
pub struct TosuExecutableBody {
    pub path: String,
}

/// 在阻塞线程池中执行同步 tosu 操作，标签沿用 OPP 命令层的操作名。
async fn run_blocking<T: Send + 'static>(
    label: &'static str,
    operation: &'static str,
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tasks::blocking_io(label, move || {
        let span = global().map(|logger| logger.operation("tosu.command", operation));
        finish_span(span, work())
    })
    .await?
}

/// 读取 tosu 当前状态。
pub async fn get_status(
    State(core): State<Arc<Core>>,
) -> Result<Json<tosu::models::TosuStatus>, ApiError> {
    Ok(Json(tosu::get_tosu_status(&core).await?))
}

/// 返回内存中保留的最近 tosu 日志。
pub async fn get_logs(
    State(core): State<Arc<Core>>,
) -> Result<Json<Vec<tosu::models::TosuLogEntry>>, ApiError> {
    Ok(Json(
        run_blocking("get_tosu_logs", "get_tosu_logs", move || {
            tosu::get_tosu_logs(&core)
        })
        .await?,
    ))
}

/// 校验并保存 tosu 可执行文件路径，返回最新状态。
pub async fn set_executable(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<TosuExecutableBody>,
) -> Result<Json<tosu::models::TosuStatus>, ApiError> {
    Ok(Json(
        run_blocking("set_tosu_executable", "set_tosu_executable", move || {
            tosu::set_tosu_executable(&core, body.path)
        })
        .await?,
    ))
}

/// 校验并保存 tosu-lyrics 代理可执行文件路径，返回最新状态。
pub async fn set_lyrics_executable(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<TosuExecutableBody>,
) -> Result<Json<tosu::models::TosuStatus>, ApiError> {
    Ok(Json(
        run_blocking(
            "set_tosu_lyrics_executable",
            "set_tosu_lyrics_executable",
            move || tosu::set_tosu_lyrics_executable(&core, body.path),
        )
        .await?,
    ))
}

/// 按当前设置启动 tosu，并在 API 就绪后刷新选中的 OBS 浏览器源。
pub async fn start(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    run_blocking("start_managed_tosu", "start_managed_tosu", move || {
        crate::features::obs::start_managed_tosu(&core)
    })
    .await?;
    Ok(Json(()))
}

/// 停止 OPP 托管的 tosu 子进程。
pub async fn stop(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    tosu::stop_tosu(&core).await?;
    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};

    use crate::server::test_support::{get, json_request, response_json, test_router};

    // POST /v1/tosu/start 会真正拉起 tosu 进程，测试绝不调用它。

    #[tokio::test]
    async fn status_reports_json_object_on_a_fresh_data_directory() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/tosu").await;
        assert_eq!(response.status(), StatusCode::OK);
        // 本机是否装有 tosu 因机器而异，只断言返回一个状态对象。
        assert!(response_json(response).await.is_object());
    }

    #[tokio::test]
    async fn logs_returns_an_array() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/tosu/logs").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response_json(response).await.is_array());
    }

    #[tokio::test]
    async fn executable_without_install_is_rejected_by_validation() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/tosu/executable",
            r#"{"path":"missing-tosu"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "TOSU_EXECUTABLE_NOT_FOUND"
        );
    }

    #[tokio::test]
    async fn lyrics_executable_without_install_is_rejected_by_validation() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/tosu/lyrics_executable",
            r#"{"path":"missing-tosu-lyrics"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(response_json(response).await["code"].is_string());
    }

    #[tokio::test]
    async fn stop_without_owned_process_reports_not_owned() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/tosu/stop", "").await;
        // 与 OPP 命令一致：没有托管实例时 stop 返回 TOSU_NOT_OWNED（400）。
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "TOSU_NOT_OWNED");
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::PUT, "/v1/tosu/executable", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
