//! 账号接口：登录状态、OAuth 会话、凭据、资料与成绩缓存、头像解析。

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use serde::Deserialize;

use crate::Core;
use crate::domain::{
    AuthStatus, Cached, DisconnectResult, OwnProfile, PendingOAuth, Ruleset, SavedCredentials,
    Score, ScoreCategory,
};
use crate::error::{CommandError, CommandResult};
use crate::features::account;
use crate::infrastructure::tasks;

use super::{ApiError, ApiJson, params};

/// 把查询串中的 ruleset 字符串解析为 `Ruleset`。
fn parse_ruleset(value: &str) -> CommandResult<Ruleset> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| CommandError::invalid_args("ruleset", "必须是 osu、taiko、fruits 或 mania"))
}

/// 把查询串中的 category 字符串解析为 `ScoreCategory`。
fn parse_category(value: &str) -> CommandResult<ScoreCategory> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| CommandError::invalid_args("category", "必须是 best、pinned 或 recent"))
}

/// 请求体：OAuth 应用凭据。
#[derive(Deserialize)]
pub struct CredentialsBody {
    pub client_id: String,
    pub client_secret: String,
}

/// 请求体：断开账号；`revoke` 缺省为 false。
#[derive(Deserialize)]
pub struct DisconnectBody {
    #[serde(default)]
    pub revoke: bool,
}

/// 请求体：头像落盘路径解析参数。
#[derive(Deserialize)]
pub struct AvatarBody {
    pub user_id: u64,
    pub avatar_url: String,
}

/// 查询登录状态（同步服务，卸载到阻塞池执行）。
pub async fn get_auth_status(State(core): State<Arc<Core>>) -> Result<Json<AuthStatus>, ApiError> {
    let core = std::sync::Arc::clone(&core);
    let status =
        tasks::blocking_io("get_auth_status", move || account::auth_status(&core)).await??;
    Ok(Json(status))
}

/// 发起一次可取消的 OAuth 登录；登录结果经 `oauth-result` 事件推送。
pub async fn begin_oauth(State(core): State<Arc<Core>>) -> Result<Json<PendingOAuth>, ApiError> {
    Ok(Json(account::oauth::begin(Arc::clone(&core)).await?))
}

/// 取消正在等待浏览器回调的 OAuth 登录会话。
pub async fn cancel_oauth(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    account::oauth::cancel(&core)?;
    Ok(Json(()))
}

/// 校验并保存 OAuth 应用凭据（同步服务，卸载到阻塞池执行）。
pub async fn save_credentials(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<CredentialsBody>,
) -> Result<Json<SavedCredentials>, ApiError> {
    let saved = tasks::blocking_io("save_oauth_credentials", move || {
        account::save_credentials(&core, body.client_id, body.client_secret)
    })
    .await??;
    Ok(Json(saved))
}

/// 断开 osu! 账号：可选吊销服务端令牌，并清除本地令牌与缓存。
pub async fn disconnect(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<DisconnectBody>,
) -> Result<Json<DisconnectResult>, ApiError> {
    let (revoked, warning) = account::disconnect(&core, body.revoke).await?;
    Ok(Json(DisconnectResult { revoked, warning }))
}

/// 读取当前用户资料（优先缓存）。
pub async fn get_own_profile(
    State(core): State<Arc<Core>>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Cached<OwnProfile>>, ApiError> {
    let ruleset = parse_ruleset(&params::required_query(raw_query.clone(), "ruleset")?)?;
    let force_refresh = params::optional_bool(raw_query, "force_refresh", false)?;
    Ok(Json(
        account::own_profile(&core, ruleset, force_refresh).await?,
    ))
}

/// 分页读取当前用户成绩（优先缓存）。
pub async fn get_scores(
    State(core): State<Arc<Core>>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Cached<Vec<Score>>>, ApiError> {
    let ruleset = parse_ruleset(&params::required_query(raw_query.clone(), "ruleset")?)?;
    let category = parse_category(&params::required_query(raw_query.clone(), "category")?)?;
    let offset = params::parse_u32(
        &params::required_query(raw_query.clone(), "offset")?,
        "offset",
    )?;
    let limit = params::parse_u8(
        &params::required_query(raw_query.clone(), "limit")?,
        "limit",
    )?;
    let force_refresh = params::optional_bool(raw_query, "force_refresh", false)?;
    Ok(Json(
        account::scores(&core, ruleset, category, offset, limit, force_refresh).await?,
    ))
}

/// 清空资料/成绩缓存与头像缓存目录（同步服务，卸载到阻塞池执行）。
pub async fn clear_cache(State(core): State<Arc<Core>>) -> Result<Json<()>, ApiError> {
    let core = std::sync::Arc::clone(&core);
    tasks::blocking_io("clear_profile_cache", move || {
        account::clear_profile_cache(&core)
    })
    .await??;
    Ok(Json(()))
}

/// 解析头像的本地落盘路径；需要时下载并缓存头像。
pub async fn resolve_avatar(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<AvatarBody>,
) -> Result<Json<Option<String>>, ApiError> {
    Ok(Json(
        account::resolve_avatar_file(&core, body.user_id, body.avatar_url).await?,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use http_body_util::BodyExt;

    use crate::server::test_support::{get, json_request, response_json, test_router};

    // 依赖系统密钥环、OAuth 回调端口或外网的路径（登录状态、OAuth 发起、
    // 资料与成绩的真实获取、断开账号、头像下载）不做端到端测试，只覆盖参数校验
    // 与无需外部资源的清理路径。

    #[tokio::test]
    async fn profile_without_ruleset_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/account/profile").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn profile_with_unknown_ruleset_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/account/profile?ruleset=dog").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn profile_with_non_bool_force_refresh_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(
            &router,
            "/v1/account/profile?ruleset=osu&force_refresh=maybe",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn scores_with_missing_offset_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(
            &router,
            "/v1/account/scores?ruleset=osu&category=best&limit=50",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn scores_with_zero_limit_is_rejected_before_cache_or_keyring() {
        let (router, _dir) = test_router();
        let response = get(
            &router,
            "/v1/account/scores?ruleset=osu&category=best&offset=0&limit=0",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_SCORE_LIMIT");
    }

    #[tokio::test]
    async fn credentials_with_non_numeric_client_id_are_rejected() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/account/credentials",
            r#"{"client_id":"abc","client_secret":"0123456789abcdef"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_CLIENT_ID");
    }

    #[tokio::test]
    async fn credentials_with_short_client_secret_are_rejected() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/account/credentials",
            r#"{"client_id":"123","client_secret":"short"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "INVALID_CLIENT_SECRET"
        );
    }

    #[tokio::test]
    async fn credentials_with_invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::PUT, "/v1/account/credentials", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn cancel_oauth_on_a_fresh_core_returns_null() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::DELETE, "/v1/account/oauth", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"null");
    }

    #[tokio::test]
    async fn clear_cache_on_a_fresh_core_returns_null() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::DELETE, "/v1/account/cache", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"null");
    }
}
