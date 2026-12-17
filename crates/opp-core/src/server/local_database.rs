//! 本地数据库接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::error::CommandResult;
use crate::features::local_database::models::LocalDatabaseStatus;
use crate::infrastructure::logging::{finish_span, global};
use crate::infrastructure::tasks;

use super::{ApiError, ApiJson};

/// 请求体：数据库目录。
#[derive(Deserialize)]
pub struct DatabaseDirectoryBody {
    pub directory: String,
}

/// 在阻塞线程池中执行同步数据库操作，标签沿用 OPP 命令层的命令名。
async fn run_blocking<T: Send + 'static>(
    label: &'static str,
    operation: &'static str,
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tasks::blocking_io(label, move || {
        let span = global().map(|logger| logger.operation("local_database.command", operation));
        finish_span(span, work())
    })
    .await?
}

/// 查询数据库当前状态（首次调用触发加载）。
pub async fn get_status(
    State(core): State<Arc<Core>>,
) -> Result<Json<LocalDatabaseStatus>, ApiError> {
    Ok(Json(
        run_blocking("get_local_database_status", "get_status", move || {
            core.local_database.status()
        })
        .await?,
    ))
}

/// 在指定目录完成首次初始化。
pub async fn initialize(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<DatabaseDirectoryBody>,
) -> Result<Json<LocalDatabaseStatus>, ApiError> {
    Ok(Json(
        run_blocking("initialize_local_database", "initialize", move || {
            core.local_database.initialize(&body.directory)
        })
        .await?,
    ))
}

/// 关闭并重新加载配置与数据库（目录恢复、文件解锁后重试）。
pub async fn retry(State(core): State<Arc<Core>>) -> Result<Json<LocalDatabaseStatus>, ApiError> {
    Ok(Json(
        run_blocking("retry_local_database", "retry", move || {
            core.local_database.retry()
        })
        .await?,
    ))
}

/// 到指定目录重新定位既有数据库（UUID 必须匹配原库）。
pub async fn locate(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<DatabaseDirectoryBody>,
) -> Result<Json<LocalDatabaseStatus>, ApiError> {
    Ok(Json(
        run_blocking("locate_local_database", "locate", move || {
            core.local_database.locate(&body.directory)
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use axum::http::{Method, StatusCode};

    use crate::server::test_support::{get, json_request, response_json, test_router};

    fn path_string(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    // 不含缓存索引迁移：那一步属于 local_analysis，尚未迁入 opp-core。

    #[tokio::test]
    async fn fresh_status_is_unconfigured() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/local_database").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["phase"], "unconfigured");
        assert!(value["recommended_directory"].is_string());
    }

    #[tokio::test]
    async fn initialize_creates_a_ready_database() {
        let (router, data_dir) = test_router();
        let database_dir = data_dir.path().join("datasets");
        // 用 json! 组装请求体，避免 Windows 路径的反斜杠破坏 JSON 转义。
        let body = serde_json::json!({ "directory": path_string(&database_dir) }).to_string();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/local_database/initialize",
            &body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["phase"], "ready");
        assert!(value["database_uuid"].is_string());
    }

    #[tokio::test]
    async fn retry_on_fresh_directory_stays_unconfigured() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/local_database/retry", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await["phase"], "unconfigured");
    }

    #[tokio::test]
    async fn locate_without_configuration_reports_missing_identity() {
        let (router, data_dir) = test_router();
        let body = serde_json::json!({
            "directory": path_string(&data_dir.path().join("elsewhere"))
        })
        .to_string();
        let response =
            json_request(&router, Method::POST, "/v1/local_database/locate", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "DATABASE_NOT_CONFIGURED"
        );
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/local_database/initialize",
            "{not json",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
