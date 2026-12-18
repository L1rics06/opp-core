//! 设置接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;

use crate::Core;
use crate::domain::AppSettings;
use crate::features::settings;

use super::{ApiError, ApiJson};

/// 请求体：引导已完成版本。
#[derive(Deserialize)]
pub struct OnboardingBody {
    pub version: u32,
}

/// 读取应用设置。
pub async fn get_settings(State(core): State<Arc<Core>>) -> Result<Json<AppSettings>, ApiError> {
    Ok(Json(settings::get(&core).await?))
}

/// 标记全局引导已完成。
pub async fn mark_onboarding(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<OnboardingBody>,
) -> Result<Json<AppSettings>, ApiError> {
    Ok(Json(
        settings::mark_onboarding_seen(&core, body.version).await?,
    ))
}

/// 标记单页引导已完成。
pub async fn mark_page_onboarding(
    State(core): State<Arc<Core>>,
    Path(page_id): Path<String>,
    ApiJson(body): ApiJson<OnboardingBody>,
) -> Result<Json<AppSettings>, ApiError> {
    Ok(Json(
        settings::mark_page_onboarding_seen(&core, page_id, body.version).await?,
    ))
}

/// 持久化新设置，返回保存后的完整设置。
pub async fn update_settings(
    State(core): State<Arc<Core>>,
    ApiJson(settings): ApiJson<AppSettings>,
) -> Result<Json<AppSettings>, ApiError> {
    Ok(Json(settings::update(&core, settings).await?))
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

    fn test_router() -> (axum::Router, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        (Server::new(core).router(), dir)
    }

    async fn post_json(router: &axum::Router, uri: &str, body: &str) -> axum::response::Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn put_json(router: &axum::Router, uri: &str, body: &str) -> axum::response::Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn response_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn get_settings_returns_settings_with_default_download_directory() {
        let (router, _dir) = test_router();
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/v1/settings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert!(value["beatmap_download_directory"].is_string());
    }

    #[tokio::test]
    async fn mark_onboarding_only_raises_version() {
        let (router, _dir) = test_router();
        let response = post_json(&router, "/v1/settings/onboarding", r#"{"version":3}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await["onboarding_version"], 3);
        let response = post_json(&router, "/v1/settings/onboarding", r#"{"version":1}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await["onboarding_version"], 3);
    }

    #[tokio::test]
    async fn page_onboarding_rejects_invalid_page_id() {
        let (router, _dir) = test_router();
        let response = post_json(
            &router,
            "/v1/settings/onboarding/bad%20id",
            r#"{"version":1}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = response_json(response).await;
        assert_eq!(value["code"], "INVALID_PAGE_ID");
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = post_json(&router, "/v1/settings/onboarding", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn missing_version_field_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = post_json(&router, "/v1/settings/onboarding", "{}").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn put_settings_with_empty_object_uses_serde_defaults() {
        let (router, _dir) = test_router();
        let response = put_json(&router, "/v1/settings", "{}").await;
        assert_eq!(response.status(), StatusCode::OK);
        // `AppSettings` 的所有字段都带 serde 默认值，`{}` 反序列化为默认设置
        // （默认缓存上限是 512 MiB，而非钳制下限 64）。
        assert_eq!(response_json(response).await["cache_limit_mb"], 512);
    }

    #[tokio::test]
    async fn put_settings_clamps_cache_limit_mb_into_range() {
        let (router, _dir) = test_router();
        let response = put_json(&router, "/v1/settings", r#"{"cache_limit_mb":1}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await["cache_limit_mb"], 64);
    }

    #[tokio::test]
    async fn put_settings_with_invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = put_json(&router, "/v1/settings", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
