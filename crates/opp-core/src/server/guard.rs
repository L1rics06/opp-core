//! 本机来源校验：Host 与 Origin 必须指向回环主机。

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use url::Url;

use super::error::json_error;

/// 判断主机名是否本机回环主机。
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    host == "127.0.0.1" || host == "localhost" || host == "::1" || host.ends_with(".localhost")
}

/// 从 `Host` 头的值中剥离端口：方括号 IPv6 取括号内部分；单冒号取冒号前部分；
/// 没有端口或多个冒号（裸 IPv6）就是整个值。
fn host_without_port(value: &str) -> &str {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((host, _)) => host,
            None => value,
        };
    }
    match value.matches(':').count() {
        1 => value.split(':').next().unwrap_or(value),
        _ => value,
    }
}

/// 解析 `Origin` 并判断其主机名是否本机；解析失败视为非本机。
fn origin_is_loopback(value: &str) -> bool {
    Url::parse(value)
        .ok()
        .and_then(|url| url.host_str().map(is_loopback_host))
        .unwrap_or(false)
}

/// 拒绝 Host 或 Origin 指向非本机的请求；两个头都不存在时（curl 等非浏览器客户端）放行。
pub async fn loopback_only(req: Request, next: Next) -> Response {
    if let Some(value) = header_text(req.headers(), &axum::http::header::HOST)
        && !is_loopback_host(host_without_port(&value))
    {
        crate::log_warn!("server.guard", "已拒绝 Host 非本机的请求");
        return json_error(StatusCode::FORBIDDEN, "FORBIDDEN_HOST", "仅允许本机访问");
    }
    if let Some(value) = header_text(req.headers(), &axum::http::header::ORIGIN)
        && !origin_is_loopback(&value)
    {
        crate::log_warn!("server.guard", "已拒绝 Origin 非本机的请求");
        return json_error(StatusCode::FORBIDDEN, "FORBIDDEN_ORIGIN", "仅允许本机来源");
    }
    next.run(req).await
}

/// 先执行回环与令牌校验，再阻止已关闭实例接受新请求。
pub(super) async fn running(
    axum::extract::State(core): axum::extract::State<std::sync::Arc<crate::Core>>,
    req: Request,
    next: Next,
) -> Response {
    if core.local_analysis.is_stopping() {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "CORE_STOPPING",
            "核心正在关闭或已关闭",
        );
    }
    next.run(req).await
}

fn header_text(headers: &HeaderMap, name: &axum::http::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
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

    use super::{host_without_port, is_loopback_host};

    fn test_router() -> (axum::Router, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        (Server::new(core).router(), dir)
    }

    async fn get_with_header(
        router: &axum::Router,
        uri: &str,
        name: &str,
        value: &str,
    ) -> axum::response::Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(name, value)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn response_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn loopback_hosts_pass_and_others_fail() {
        for host in ["127.0.0.1", "localhost", "::1", "app.localhost"] {
            assert!(is_loopback_host(host), "{host} 应视为本机");
        }
        for host in ["evil.example", "127.0.0.1.evil.example", "local"] {
            assert!(!is_loopback_host(host), "{host} 不应视为本机");
        }
    }

    #[test]
    fn host_header_port_is_stripped() {
        assert_eq!(host_without_port("127.0.0.1:4321"), "127.0.0.1");
        assert_eq!(host_without_port("localhost"), "localhost");
        assert_eq!(host_without_port("[::1]:1234"), "::1");
        assert_eq!(host_without_port("[::1]"), "::1");
        assert_eq!(host_without_port("::1"), "::1");
    }

    #[tokio::test]
    async fn foreign_host_is_forbidden() {
        let (router, _dir) = test_router();
        let response = get_with_header(&router, "/v1/settings", "host", "evil.example").await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let value = response_json(response).await;
        assert_eq!(value["code"], "FORBIDDEN_HOST");
        assert_eq!(value["message"], "仅允许本机访问");
    }

    #[tokio::test]
    async fn loopback_host_with_port_passes() {
        let (router, _dir) = test_router();
        let response = get_with_header(&router, "/v1/settings", "host", "127.0.0.1:4321").await;
        assert_ne!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn foreign_origin_is_forbidden() {
        let (router, _dir) = test_router();
        let response =
            get_with_header(&router, "/v1/settings", "origin", "https://evil.example").await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let value = response_json(response).await;
        assert_eq!(value["code"], "FORBIDDEN_ORIGIN");
        assert_eq!(value["message"], "仅允许本机来源");
    }

    #[tokio::test]
    async fn loopback_origins_pass() {
        for origin in ["http://localhost:1420", "tauri://localhost"] {
            let (router, _dir) = test_router();
            let response = get_with_header(&router, "/v1/settings", "origin", origin).await;
            assert_ne!(
                response.status(),
                StatusCode::FORBIDDEN,
                "Origin {origin} 应放行"
            );
        }
    }

    #[tokio::test]
    async fn request_without_host_and_origin_passes() {
        let (router, _dir) = test_router();
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/settings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
