//! lazer 磁盘工具接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::tools::lazer_dedupe::{LazerDedupeResult, cancel_lazer_dedupe, dedupe_lazer_files};
use crate::tools::lazer_disk_usage::{LazerDiskUsage, get_lazer_disk_usage};

use super::{ApiError, ApiJson};

/// 请求体：是否为演练模式（`true` 只统计可释放空间，不替换文件）。
#[derive(Deserialize)]
pub struct DedupeBody {
    #[serde(default)]
    pub dry_run: bool,
}

/// 统计 lazer 数据目录的逻辑总大小与排除硬链接后的实际占用。
pub async fn disk_usage(State(core): State<Arc<Core>>) -> Result<Json<LazerDiskUsage>, ApiError> {
    Ok(Json(get_lazer_disk_usage(&core).await?))
}

/// 启动 lazer 去重任务，进度经事件总线 `lazer-dedupe-progress` 推送。
pub async fn dedupe(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<DedupeBody>,
) -> Result<Json<LazerDedupeResult>, ApiError> {
    Ok(Json(dedupe_lazer_files(&core, body.dry_run).await?))
}

/// 请求取消正在进行的去重任务；无任务时同样返回成功。
pub async fn cancel_dedupe() -> Result<Json<()>, ApiError> {
    cancel_lazer_dedupe();
    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};

    use crate::server::test_support::{get, json_request, response_json, test_router};

    // 真实去重会把本机 lazer 的重复文件替换为指向 stable 的硬链接，
    // 因此绝不以有效请求体调用 `/v1/lazer/dedupe`，唯一测试是坏请求体。

    #[tokio::test]
    async fn dedupe_rejects_a_broken_body() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/lazer/dedupe", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    /// 探测结果依赖本机安装情况：未检测到 lazer 数据目录时断言
    /// `LAZER_NOT_FOUND`；检测到时统计走真实目录，只断言结果形状。
    #[tokio::test]
    async fn disk_usage_without_a_lazer_source_is_rejected_or_reports_the_real_root() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/lazer/disk_usage").await;
        match response.status() {
            StatusCode::BAD_REQUEST => {
                assert_eq!(response_json(response).await["code"], "LAZER_NOT_FOUND");
            }
            StatusCode::OK => {
                let value = response_json(response).await;
                assert!(value["path"].as_str().is_some_and(|path| !path.is_empty()));
                assert!(value["total_size"].is_u64());
                assert!(value["unique_size"].is_u64());
                assert!(value["file_count"].is_u64());
            }
            status => panic!("disk_usage 返回了意外的状态码：{status}"),
        }
    }

    #[tokio::test]
    async fn cancel_without_a_running_task_returns_null() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/lazer/dedupe/cancel", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await, serde_json::Value::Null);
    }
}
