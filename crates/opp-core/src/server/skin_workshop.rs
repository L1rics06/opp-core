//! 皮肤工坊接口：`.osk` 包导入、资源树浏览与组件修改、配置读取。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::features::local_analysis::{LocalClient, LocalSkinSummary};
use crate::features::skin_workshop::models::{
    SkinAssetPayload, SkinConfigDocument, SkinPartPreview, SkinTree, SkinWorkshopAction,
    SkinWorkshopMutationResult, SkinWorkshopPreset, SkinWorkshopWriteMode,
};
use crate::features::skin_workshop::operations;

use super::{ApiError, ApiJson};

/// 请求体：要打开的 `.osk` 皮肤包路径。
#[derive(Deserialize)]
pub struct PackageBody {
    pub path: String,
}

/// 请求体：目标皮肤、写入模式与要执行的单条修改动作。
#[derive(Deserialize)]
pub struct ActionBody {
    pub target_skin_resource_id: String,
    pub mode: SkinWorkshopWriteMode,
    pub action: SkinWorkshopAction,
}

/// 请求体：目标皮肤、写入模式与要执行的预设工作流。
#[derive(Deserialize)]
pub struct PresetBody {
    pub target_skin_resource_id: String,
    pub mode: SkinWorkshopWriteMode,
    pub preset: SkinWorkshopPreset,
}

/// 请求体：客户端与皮肤资源 ID。
#[derive(Deserialize)]
pub struct SkinResourceBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
}

/// 请求体：皮肤内某个分组（含子分组）的预览键。
#[derive(Deserialize)]
pub struct PartPreviewBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
    pub part_key: String,
}

/// 请求体：皮肤内单个资源的内容读取。
#[derive(Deserialize)]
pub struct AssetBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
    pub asset_id: String,
}

/// 打开 `.osk` 皮肤包：解压到工坊临时目录并返回皮肤摘要。
pub async fn open_package(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<PackageBody>,
) -> Result<Json<LocalSkinSummary>, ApiError> {
    Ok(Json(
        operations::open_skin_workshop_package(&core, body.path).await?,
    ))
}

/// 在指定皮肤上执行单条修改动作，按写入模式覆写原位或另存副本。
pub async fn execute_action(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ActionBody>,
) -> Result<Json<SkinWorkshopMutationResult>, ApiError> {
    Ok(Json(
        operations::execute_skin_workshop_action(
            &core,
            body.target_skin_resource_id,
            body.mode,
            body.action,
        )
        .await?,
    ))
}

/// 执行预设工作流（当前为 Mania 迁移），同样受写入模式约束。
pub async fn execute_preset(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<PresetBody>,
) -> Result<Json<SkinWorkshopMutationResult>, ApiError> {
    Ok(Json(
        operations::execute_skin_workshop_preset(
            &core,
            body.target_skin_resource_id,
            body.mode,
            body.preset,
        )
        .await?,
    ))
}

/// 构建指定皮肤的资源分组目录树。
pub async fn get_tree(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<SkinResourceBody>,
) -> Result<Json<SkinTree>, ApiError> {
    Ok(Json(
        operations::get_skin_workshop_tree(&core, body.client, body.skin_resource_id).await?,
    ))
}

/// 预览某个分组（含子分组）下的全部资源变体。
pub async fn get_part_preview(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<PartPreviewBody>,
) -> Result<Json<SkinPartPreview>, ApiError> {
    Ok(Json(
        operations::get_skin_workshop_part_preview(
            &core,
            body.client,
            body.skin_resource_id,
            body.part_key,
        )
        .await?,
    ))
}

/// 读取单个资源内容，以 base64 `data:` URL 返回供前端预览。
pub async fn get_asset(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<AssetBody>,
) -> Result<Json<SkinAssetPayload>, ApiError> {
    Ok(Json(
        operations::get_skin_workshop_asset(
            &core,
            body.client,
            body.skin_resource_id,
            body.asset_id,
        )
        .await?,
    ))
}

/// 读取 `skin.ini` 的结构化文档（节、条目、错误与原始源码）。
pub async fn get_config(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<SkinResourceBody>,
) -> Result<Json<SkinConfigDocument>, ApiError> {
    Ok(Json(
        operations::get_skin_workshop_config(&core, body.client, body.skin_resource_id).await?,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use crate::server::test_support::{json_request, response_json, test_router};

    // 快乐路径需要真实的 stable 皮肤目录或 .osk 皮肤包：解包、目录树与
    // 组件写入不在测试中执行，只校验请求体与服务的确定性前置错误。

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        for uri in [
            "/v1/skin_workshop/package",
            "/v1/skin_workshop/action",
            "/v1/skin_workshop/preset",
            "/v1/skin_workshop/tree",
            "/v1/skin_workshop/part_preview",
            "/v1/skin_workshop/asset",
            "/v1/skin_workshop/config",
        ] {
            let response = json_request(&router, Method::POST, uri, "{not json").await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                response_json(response).await["code"],
                "INVALID_ARGS",
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn opening_a_missing_package_fails_with_read_error() {
        let (router, dir) = test_router();
        let missing = dir
            .path()
            .join("missing-skin.osk")
            .to_string_lossy()
            .replace('\\', "/");
        // 用 json! 组装请求体，避免 Windows 路径的反斜杠破坏 JSON 转义。
        let body = json!({ "path": missing }).to_string();
        let response =
            json_request(&router, Method::POST, "/v1/skin_workshop/package", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "SKIN_PACKAGE_READ_ERROR"
        );
    }

    // 组件浏览只支持 stable：lazer 客户端在读取索引之前就被服务拒绝，与机器无关。
    #[tokio::test]
    async fn tree_rejects_the_lazer_client() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/skin_workshop/tree",
            r#"{"client":"lazer","skin_resource_id":"x"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "SKIN_WORKSHOP_LAZER_READ_ONLY"
        );
    }

    #[tokio::test]
    async fn asset_with_unknown_client_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/skin_workshop/asset",
            r#"{"client":"wii","skin_resource_id":"x"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
