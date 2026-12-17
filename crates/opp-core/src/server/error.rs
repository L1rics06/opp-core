//! HTTP 错误响应与请求体提取。

use axum::Json;
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;

use crate::error::CommandError;

/// 把 `CommandError` 转成"状态码 + 错误 JSON"的响应。
pub struct ApiError(pub CommandError);

impl From<CommandError> for ApiError {
    fn from(error: CommandError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (status_code(&self.0), Json(self.0)).into_response()
    }
}

/// 构造 `{"code":..,"message":..}` 形式的 JSON 错误响应，供本目录内的校验中间件共用。
pub(crate) fn json_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "code": code, "message": message })),
    )
        .into_response()
}

/// 按稳定错误码与限流标记决定 HTTP 状态码。
fn status_code(error: &CommandError) -> StatusCode {
    if matches!(
        error.code.as_str(),
        "AUTH_REQUIRED" | "CREDENTIALS_REQUIRED"
    ) {
        StatusCode::UNAUTHORIZED
    } else if error.retry_after_seconds.is_some() {
        StatusCode::TOO_MANY_REQUESTS
    } else if error.code == "NETWORK_ERROR" {
        StatusCode::BAD_GATEWAY
    } else if matches!(error.code.as_str(), "IO_ERROR" | "INTERNAL_ERROR") {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::BAD_REQUEST
    }
}

/// 请求体提取器：反序列化失败时返回 `INVALID_ARGS`。
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => {
                crate::log_warn!("server", "请求体无法解析：{rejection}");
                Err(ApiError(CommandError::invalid_args(
                    "body",
                    "请求体格式不正确",
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use crate::Core;
    use crate::error::CommandError;
    use crate::server::Server;

    use super::{ApiError, status_code};

    fn rejection_status(error: CommandError) -> StatusCode {
        ApiError(error).into_response().status()
    }

    #[test]
    fn status_codes_follow_error_code() {
        assert_eq!(rejection_status(CommandError::auth_required()), 401);
        assert_eq!(
            rejection_status(
                CommandError::new("RATE_LIMITED", "请求过于频繁").retry_after(Some(2))
            ),
            429
        );
        assert_eq!(rejection_status(CommandError::network("上游不可达")), 502);
        assert_eq!(
            rejection_status(CommandError::new("IO_ERROR", "磁盘故障")),
            500
        );
        assert_eq!(
            status_code(&CommandError::new("OTHER_ERROR", "其他错误")),
            400
        );
    }

    #[tokio::test]
    async fn api_json_rejection_does_not_echo_body() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let router = Server::new(core).router();
        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/settings/onboarding")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"version":"s3cr3t"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["code"], "INVALID_ARGS");
        assert!(!text.contains("s3cr3t"));
    }
}
