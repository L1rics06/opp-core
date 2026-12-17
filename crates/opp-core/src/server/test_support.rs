//! 供本目录各路由模块测试共用的辅助：路由构造、请求发送与响应解析。

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

use crate::Core;
use crate::server::Server;

/// 用临时数据目录构造不带令牌的路由；返回目录以维持其生命周期。
pub(super) fn test_router() -> (axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(dir.path()).unwrap());
    (Server::new(core).router(), dir)
}

/// 用调用方构造的 `Core` 构造路由（用于定制设置等场景）；调用方自行持有数据目录。
pub(super) fn router_with(core: Arc<Core>) -> axum::Router {
    Server::new(core).router()
}

/// 发送 GET 请求。
pub(super) async fn get(router: &axum::Router, uri: &str) -> axum::response::Response {
    router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// 发送带 JSON 请求体的 POST/PUT 请求。
pub(super) async fn json_request(
    router: &axum::Router,
    method: Method,
    uri: &str,
    body: &str,
) -> axum::response::Response {
    router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 把响应体解析为 JSON。
pub(super) async fn response_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}
