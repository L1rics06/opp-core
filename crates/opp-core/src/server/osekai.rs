//! Osekai 奖章接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde_json::Value;

use crate::Core;
use crate::features;

use super::{ApiError, params};

/// 拉取全部奖章列表。
pub async fn get_medals(State(_core): State<Arc<Core>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(features::osekai::get("/medals/get_all").await?))
}

/// 读取单个奖章的补充信息。
pub async fn get_medal_detail(
    State(_core): State<Arc<Core>>,
    Path(medal_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let medal_id = params::parse_u64(&medal_id, "medal_id")?;
    Ok(Json(
        features::osekai::get(&format!("/medals/{medal_id}/extra")).await?,
    ))
}

/// 读取奖章关联的谱面推荐。
pub async fn get_medal_beatmaps(
    State(_core): State<Arc<Core>>,
    Path(medal_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let medal_id = params::parse_u64(&medal_id, "medal_id")?;
    Ok(Json(
        features::osekai::get(&format!("/medals/{medal_id}/beatmaps")).await?,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::StatusCode;

    use crate::Core;
    use crate::server::Server;
    use crate::server::test_support::{get, response_json, test_router};

    // 快乐路径需要访问 Osekai 公网接口，不做联网测试。
    // 401 用例顺带证明新路由位于令牌中间件之后。

    #[tokio::test]
    async fn non_numeric_medal_id_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/osekai/medals/abc").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = response_json(response).await;
        assert_eq!(value["code"], "INVALID_ARGS");
        assert!(value["message"].as_str().unwrap().contains("medal_id"));
    }

    #[tokio::test]
    async fn medals_require_the_bearer_token_when_configured() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let router = Server::with_token(core, Arc::from("secret-token")).router();
        let response = get(&router, "/v1/osekai/medals").await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
