//! 聊天翻译接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::features::translation::{
    self, models::TranslationOutcome, models::TranslationTestResult,
};
use crate::log_info;

use super::{ApiError, ApiJson};

/// 请求体：待翻译文本与可选的目标语言覆盖。
#[derive(Deserialize)]
pub struct TranslateTextsBody {
    pub texts: Vec<String>,
    pub target_lang: Option<String>,
}

/// 请求体：翻译服务凭据；`null` 表示清除。
#[derive(Deserialize)]
pub struct TranslationCredentialBody {
    pub credential: Option<String>,
}

/// 出站翻译（用户输入框 → 目标语言）。
pub async fn translate_texts(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<TranslateTextsBody>,
) -> Result<Json<Vec<TranslationOutcome>>, ApiError> {
    log_info!("translation", "出站翻译请求：{} 条", body.texts.len());
    Ok(Json(
        translation::translate_outgoing(&core, body.texts, body.target_lang).await?,
    ))
}

/// 保存或清除翻译服务凭据（只存系统密钥环）。
pub async fn set_credential(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<TranslationCredentialBody>,
) -> Result<Json<()>, ApiError> {
    translation::set_credential(&core, body.credential)?;
    Ok(Json(()))
}

/// 用一条固定样例验证当前翻译配置（设置页测试按钮）。
pub async fn test_connection(
    State(core): State<Arc<Core>>,
) -> Result<Json<TranslationTestResult>, ApiError> {
    Ok(Json(translation::test_connection(&core).await?))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::{Method, StatusCode};

    use crate::Core;
    use crate::server::test_support::{json_request, response_json, router_with, test_router};

    // 快乐路径需要访问翻译服务公网接口，不做联网测试；
    // 凭据写入会触碰真实系统密钥环，对应用例只覆盖请求体校验。

    #[tokio::test]
    async fn empty_texts_are_rejected_before_reading_the_keyring() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/translation/texts",
            r#"{"texts":[]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "TRANSLATION_INVALID_TEXT"
        );
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::POST, "/v1/translation/texts", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn test_connection_with_provider_off_is_disabled() {
        // 默认提供方是 google_free（会发起真实请求），因此这里显式改为 off
        // 以获得确定性的 TRANSLATION_DISABLED 结果。
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        core.store
            .update(|persisted| persisted.settings.translation_provider = "off".into())
            .unwrap();
        let router = router_with(core);
        let response = json_request(&router, Method::POST, "/v1/translation/test", "").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "TRANSLATION_DISABLED"
        );
    }

    #[tokio::test]
    async fn credential_body_must_be_json() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::PUT,
            "/v1/translation/credential",
            "{not json",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
