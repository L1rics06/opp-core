//! 访问令牌校验：HTTP 请求走 `Authorization: Bearer`，WebSocket 在升级后的第一帧认证。

use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message as WsFrame, WebSocket};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use super::error::json_error;

/// 握手通过后由服务端发出的第一帧。
pub(crate) const AUTH_OK_FRAME: &str = "{\"auth\":\"ok\"}";

/// WebSocket 握手等待第一帧的最长时间。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// 恒定时间字节比较：对齐长度后逐字节异或累加，不因公共前缀提前返回。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for index in 0..a.len().max(b.len()) {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        diff |= (left ^ right) as usize;
    }
    diff == 0
}

/// 拒绝缺少或携带错误令牌的请求；`/events` 握手放行，由升级后的第一帧认证。
pub async fn require_token(State(token): State<Arc<str>>, req: Request, next: Next) -> Response {
    if req.uri().path() == "/events" {
        return next.run(req).await;
    }
    let provided = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    if provided.is_some_and(|value| bearer_matches(value, &token)) {
        return next.run(req).await;
    }
    crate::log_warn!("server.auth", "已拒绝缺少或携带错误访问令牌的请求");
    let mut response = json_error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "需要本地访问令牌");
    response.headers_mut().insert(
        axum::http::header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer"),
    );
    response
}

/// `Bearer <令牌>`：scheme 不区分大小写，恰好一个空格分隔；令牌部分恒定时间比较。
fn bearer_matches(value: &str, token: &str) -> bool {
    const SCHEME: &[u8] = b"Bearer ";
    let bytes = value.as_bytes();
    bytes.len() > SCHEME.len()
        && bytes[..SCHEME.len()].eq_ignore_ascii_case(SCHEME)
        && constant_time_eq(&bytes[SCHEME.len()..], token.as_bytes())
}

/// WebSocket 握手：最多等 5 秒收第一帧，必须是 `{"auth":"<令牌>"}`。
///
/// 通过则补发 `{"auth":"ok"}` 并返回连接；否则发送关闭帧（4003）后返回 `None`。
pub async fn authenticate(mut socket: WebSocket, token: Arc<str>) -> Option<WebSocket> {
    let frame = tokio::time::timeout(HANDSHAKE_TIMEOUT, socket.recv()).await;
    let provided = match frame {
        Ok(Some(Ok(WsFrame::Text(text)))) => serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .get("auth")
                    .and_then(|auth| auth.as_str())
                    .map(str::to_owned)
            }),
        _ => None,
    };
    let authorized =
        provided.is_some_and(|provided| constant_time_eq(provided.as_bytes(), token.as_bytes()));
    if !authorized {
        crate::log_warn!("server.auth", "WebSocket 握手令牌校验未通过，已关闭连接");
        let _ = socket
            .send(WsFrame::Close(Some(CloseFrame {
                code: 4003,
                reason: "unauthorized".into(),
            })))
            .await;
        return None;
    }
    if socket
        .send(WsFrame::Text(AUTH_OK_FRAME.into()))
        .await
        .is_err()
    {
        return None;
    }
    Some(socket)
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

    use super::constant_time_eq;

    const TOKEN: &str = "secret-token";

    fn test_router() -> (axum::Router, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        (Server::with_token(core, Arc::from(TOKEN)).router(), dir)
    }

    async fn request_settings(
        router: &axum::Router,
        authorization: Option<&str>,
    ) -> axum::response::Response {
        let mut builder = Request::builder().uri("/v1/settings");
        if let Some(value) = authorization {
            builder = builder.header("authorization", value);
        }
        router
            .clone()
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn response_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn constant_time_eq_basic_properties() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(!constant_time_eq(b"ab", b"abc"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        // 公共前缀相同但长度不同也不相等。
        assert!(!constant_time_eq(b"secret-token", b"secret-tokens"));
    }

    #[tokio::test]
    async fn settings_without_token_is_unauthorized() {
        let (router, _dir) = test_router();
        let response = request_settings(&router, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response
                .headers()
                .get("WWW-Authenticate")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer")
        );
        let value = response_json(response).await;
        assert_eq!(value["code"], "UNAUTHORIZED");
        assert_eq!(value["message"], "需要本地访问令牌");
    }

    #[tokio::test]
    async fn settings_with_wrong_token_is_unauthorized() {
        let (router, _dir) = test_router();
        for value in [
            "Bearer wrong",
            "Bearer  secret-token",
            "Bearersecret-token",
            "Token secret-token",
        ] {
            let response = request_settings(&router, Some(value)).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "值 {value} 应被拒绝"
            );
        }
    }

    #[tokio::test]
    async fn settings_with_correct_token_is_ok() {
        let (router, _dir) = test_router();
        for value in ["Bearer secret-token", "bearer secret-token"] {
            let response = request_settings(&router, Some(value)).await;
            assert_eq!(response.status(), StatusCode::OK, "值 {value} 应放行");
        }
    }

    #[tokio::test]
    async fn healthz_does_not_need_token() {
        let (router, _dir) = test_router();
        let response = router
            .clone()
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
    async fn events_handshake_does_not_require_authorization_header() {
        let (router, _dir) = test_router();
        // 升级请求不携带 Authorization 头：不被 401 拒绝即说明中间件放行 /events。
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/events")
                    .header("host", "127.0.0.1")
                    .header("connection", "upgrade")
                    .header("upgrade", "websocket")
                    .header("sec-websocket-version", "13")
                    .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
