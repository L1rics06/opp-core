//! OpenTabletDriver（OTD）接口。

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::error::CommandResult;
use crate::features::tablet_driver;
use crate::infrastructure::logging::{finish_span, global};
use crate::infrastructure::tasks;

use super::{ApiError, ApiJson};

/// 请求体：OTD 可执行文件路径。
#[derive(Deserialize)]
pub struct OtdExecutableBody {
    pub path: String,
}

/// 请求体：备份目标目录。
#[derive(Deserialize)]
pub struct OtdBackupBody {
    pub destination_dir: String,
}

/// 在阻塞线程池中执行同步 OTD 操作，标签沿用 OPP 命令层的操作名。
async fn run_blocking<T: Send + 'static>(
    label: &'static str,
    operation: &'static str,
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tasks::blocking_io(label, move || {
        let span = global().map(|logger| logger.operation("tablet_driver.command", operation));
        finish_span(span, work())
    })
    .await?
}

/// 读取 OTD 当前状态。
pub async fn get_status(
    State(core): State<Arc<Core>>,
) -> Result<Json<tablet_driver::OtdStatus>, ApiError> {
    Ok(Json(
        run_blocking("get_status", "get_status", move || {
            tablet_driver::current_status(&core)
        })
        .await?,
    ))
}

/// 校验并保存 OTD 可执行文件路径，返回最新状态。
pub async fn set_executable(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<OtdExecutableBody>,
) -> Result<Json<tablet_driver::OtdStatus>, ApiError> {
    Ok(Json(
        run_blocking("set_executable", "set_executable", move || {
            tablet_driver::set_executable(&core, Path::new(&body.path))
        })
        .await?,
    ))
}

/// 按当前设置启动托管实例。
pub async fn start(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    run_blocking("start", "start", move || {
        tablet_driver::start_managed(&core)
    })
    .await?;
    Ok(Json(()))
}

/// 停止 OPP 托管的 OTD 子进程。
pub async fn stop(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    run_blocking("stop", "stop", move || {
        tablet_driver::service::stop(&core.otd)
    })
    .await?;
    Ok(Json(()))
}

/// 把当前 OTD 配置备份到目标目录，返回备份文件路径。
pub async fn backup(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<OtdBackupBody>,
) -> Result<Json<String>, ApiError> {
    Ok(Json(
        run_blocking("backup_config", "backup_config", move || {
            tablet_driver::backup_to(&core, Path::new(&body.destination_dir))
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use http_body_util::BodyExt;

    use crate::server::test_support::{get, json_request, response_json, test_router};

    // 快乐路径需要真实安装 OpenTabletDriver，不做进程级测试；
    // 不会真正启动 OTD 进程的用例见下方各测试。

    #[tokio::test]
    async fn status_reports_defaults_on_a_fresh_data_directory() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/otd").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["installed"], false);
        assert!(value["daemon_running"].is_boolean());
    }

    #[tokio::test]
    async fn executable_without_install_is_rejected_by_validation() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/otd/executable",
            r#"{"path":"missing-opentabletdriver"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "OTD_EXECUTABLE_NOT_FOUND"
        );
    }

    #[tokio::test]
    async fn start_without_executable_fails_before_spawning() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/otd/start", "").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "OTD_NOT_CONFIGURED");
    }

    #[tokio::test]
    async fn stop_without_owned_process_returns_null_body() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/otd/stop", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"null");
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::PUT, "/v1/otd/executable", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn backup_without_directory_is_rejected() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/otd/backup",
            r#"{"destination_dir":"missing-backup-dir"}"#,
        )
        .await;
        // 是否找到本机 OTD 配置因机器而异，两种失败都返回 400。
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
