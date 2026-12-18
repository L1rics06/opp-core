//! 相似谱面索引配置、查询与推荐接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde::Deserialize;

use crate::Core;
use crate::domain::Ruleset;
use crate::error::{CommandError, CommandResult};
use crate::features::similarity;
use crate::features::similarity::models::{
    SimilarityIndexStatus, SimilarityQueryRequest, SimilarityQueryResponse,
    SimilarityRecommendationRequest, SimilarityRecommendationResponse,
};

use super::{ApiError, ApiJson, params};

/// 把查询串中的 ruleset 字符串解析为 `Ruleset`。
fn parse_ruleset(value: &str) -> CommandResult<Ruleset> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| CommandError::invalid_args("ruleset", "必须是 osu、taiko、fruits 或 mania"))
}

/// 请求体：要配置的模式与索引目录；`directory` 为 `null` 时清除。
#[derive(Deserialize)]
pub struct ConfigureIndexBody {
    pub ruleset: Ruleset,
    pub directory: Option<String>,
}

/// 返回指定模式的相似谱面索引体检状态。
pub async fn get_index_status(
    State(core): State<Arc<Core>>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<SimilarityIndexStatus>, ApiError> {
    let ruleset = parse_ruleset(&params::required_query(raw_query, "ruleset")?)?;
    Ok(Json(
        similarity::service::index_status(&core, ruleset).await?,
    ))
}

/// 分模式保存或清除相似谱面索引目录，返回最新体检状态。
pub async fn configure_index(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ConfigureIndexBody>,
) -> Result<Json<SimilarityIndexStatus>, ApiError> {
    Ok(Json(
        similarity::service::configure_index(&core, body.ruleset, body.directory).await?,
    ))
}

/// 相似谱面查询：来源可为索引内 ID、在线链接或本地 `.osu` 文件。
pub async fn query(
    State(core): State<Arc<Core>>,
    ApiJson(request): ApiJson<SimilarityQueryRequest>,
) -> Result<Json<SimilarityQueryResponse>, ApiError> {
    Ok(Json(similarity::service::query(&core, request).await?))
}

/// 按玩家成绩生成相似谱面推荐。
pub async fn recommend(
    State(core): State<Arc<Core>>,
    ApiJson(request): ApiJson<SimilarityRecommendationRequest>,
) -> Result<Json<SimilarityRecommendationResponse>, ApiError> {
    Ok(Json(similarity::service::recommend(&core, request).await?))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use crate::server::test_support::{get, json_request, response_json, test_router};

    // 快乐路径需要真实索引目录、网络下载与 OAuth 登录，不做端到端测试。

    #[tokio::test]
    async fn missing_ruleset_query_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/similarity/index_status").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn unknown_ruleset_query_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/similarity/index_status?ruleset=dog").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn taiko_index_status_is_an_unsupported_object() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/similarity/index_status?ruleset=taiko").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert!(value.is_object());
        assert_eq!(value["state"], "unsupported");
    }

    /// 服务把“未配置”作为正常的体检结果返回，因此全新数据目录上是
    /// 200 与 `unconfigured` 状态；`SIMILARITY_INDEX_NOT_CONFIGURED`
    /// 只由 query / recommend 在索引未配置时抛出。
    #[tokio::test]
    async fn fresh_osu_index_status_reports_unconfigured() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/similarity/index_status?ruleset=osu").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["state"], "unconfigured");
    }

    #[tokio::test]
    async fn configure_index_rejects_a_broken_body() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::PUT, "/v1/similarity/index", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn taiko_index_configuration_is_an_unsupported_object() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/similarity/index",
            r#"{"ruleset":"taiko"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert!(value.is_object());
        assert_eq!(value["state"], "unsupported");
    }

    #[tokio::test]
    async fn query_rejects_a_broken_body() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::POST, "/v1/similarity/query", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn recommend_rejects_a_broken_body() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/similarity/recommend",
            "{not json",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    /// 推荐请求在读取成绩（OAuth / 网络）之前先校验索引目录：全新数据
    /// 目录上结构合法的请求直接得到 `SIMILARITY_INDEX_NOT_CONFIGURED`。
    #[tokio::test]
    async fn recommend_without_a_configured_index_fails_before_oauth() {
        let (router, _dir) = test_router();
        let body = json!({
            "ruleset": "osu",
            "kind": "recent",
            "weighting": {
                "mode": "manual",
                "difficulty_weights": {
                    "aim": 1.0,
                    "speed": 2.0,
                    "reading": 2.0,
                    "slider": 0.0,
                    "overlap": 0.25,
                },
                "parameter_weight": 1.0,
            },
            "result_limit": 5,
        });
        let response = json_request(
            &router,
            Method::POST,
            "/v1/similarity/recommend",
            &body.to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "SIMILARITY_INDEX_NOT_CONFIGURED"
        );
    }
}
