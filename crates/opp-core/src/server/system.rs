//! 系统状态接口。

use axum::Json;

use crate::infrastructure::platform::Capabilities;

/// 存活检查。
pub async fn healthz() -> &'static str {
    "ok"
}

/// 当前平台能力开关。
pub async fn capabilities() -> Json<Capabilities> {
    Json(crate::infrastructure::platform::capabilities())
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
}
