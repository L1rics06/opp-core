//! 系统状态接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};

use crate::error::{CommandError, CommandResult};
use crate::features::environment::{self, FeatureAvailability, FeatureId};
use crate::features::local_analysis::models::LocalClient;
use crate::infrastructure::platform::Capabilities;
use crate::runtime;

use super::{ApiError, params};

/// 存活检查。
pub async fn healthz() -> &'static str {
    "ok"
}

/// 当前平台能力开关。
pub async fn capabilities() -> Json<Capabilities> {
    Json(crate::infrastructure::platform::capabilities())
}

/// 解析 `client` 查询参数。
fn parse_client(value: &str) -> CommandResult<LocalClient> {
    match value {
        "stable" => Ok(LocalClient::Stable),
        "lazer" => Ok(LocalClient::Lazer),
        _ => Err(CommandError::invalid_args(
            "client",
            "必须是 stable 或 lazer",
        )),
    }
}

/// 评估指定功能在当前环境下的可用性。
pub async fn feature_availability(
    State(core): State<Arc<crate::Core>>,
    RawQuery(query): RawQuery,
) -> Result<Json<FeatureAvailability>, ApiError> {
    let client = parse_client(&params::required_query(query.clone(), "client")?)?;
    let feature: FeatureId = params::required_query(query, "feature")?.parse()?;
    let result =
        runtime::spawn_blocking(move || environment::feature_availability(&core, client, feature))
            .await
            .map_err(|error| {
                CommandError::new("INTERNAL_ERROR", format!("环境评估任务失败：{error}"))
            });
    Ok(Json(result??))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::Core;
    use crate::server::Server;
    use crate::server::test_support::{get, response_json};

    fn test_router() -> axum::Router {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        Server::new(core).router()
    }

    #[tokio::test]
    async fn healthz_returns_ok() {
        let router = test_router();
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"ok");
    }

    #[tokio::test]
    async fn capabilities_reports_platform() {
        let router = test_router();
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/v1/capabilities")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value.get("os").is_some());
        assert!(value.get("display_gamma").is_some());
        assert!(value.get("file_association").is_some());
    }

    #[tokio::test]
    async fn unknown_path_is_not_found() {
        let router = test_router();
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/v1/nothing")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn feature_availability_reports_result_with_token() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let router = Server::with_token(core, Arc::from("secret-token")).router();
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/feature-availability?client=stable&feature=game_launch")
                    .header("authorization", "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["feature"], "game_launch");
        assert!(value["status"].is_string());
        assert!(value.get("reason_code").is_some());
    }

    #[tokio::test]
    async fn feature_availability_requires_the_bearer_token_when_configured() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let router = Server::with_token(core, Arc::from("secret-token")).router();
        let response = get(
            &router,
            "/v1/feature-availability?client=stable&feature=game_launch",
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn feature_availability_rejects_invalid_input() {
        let router = test_router();
        for uri in [
            "/v1/feature-availability",
            "/v1/feature-availability?client=steam&feature=game_launch",
            "/v1/feature-availability?client=stable&feature=bogus",
        ] {
            let response = get(&router, uri).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let value = response_json(response).await;
            assert_eq!(value["code"], "INVALID_ARGS");
        }
        let response = get(
            &router,
            "/v1/feature-availability?client=stable&feature=nope",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = response_json(response).await;
        assert!(value["message"].as_str().unwrap().contains("feature"));
    }
}
