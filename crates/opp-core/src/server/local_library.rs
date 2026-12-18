//! 本地库（数据源、谱面、皮肤、成绩）接口。
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use serde::{Deserialize, Serialize};

use crate::Core;
use crate::domain::Ruleset;
use crate::error::{CommandError, CommandResult};
use crate::features::beatmap_import;
use crate::features::local_analysis;
use crate::features::local_analysis::models::{
    BackgroundSize, BeatmapQuery, LocalArtwork, LocalBeatmapAudioPayload, LocalBeatmapDetail,
    LocalBeatmapPresence, LocalBeatmapSetSummary, LocalBeatmapSummary, LocalClient,
    LocalIndexLoadStatus, LocalLibraryStorageStatus, LocalLibrarySummary, LocalSkinAssetPayload,
    LocalSkinDetail, LocalSkinPreview, LocalSkinSummary, LocalSourceStatus, Page, SkinQuery,
};
use crate::features::local_scores;
use crate::infrastructure::tasks;

use super::params;
use super::{ApiError, ApiJson};

/// 请求体：手动指定的数据源目录。
#[derive(Deserialize)]
pub struct SourcePathBody {
    pub path: String,
}

/// 请求体：扫描客户端与是否强制全量重建。
#[derive(Deserialize)]
pub struct ScanBody {
    pub client: LocalClient,
    #[serde(default)]
    pub force: bool,
}

/// 请求体：要取消扫描的客户端。
#[derive(Deserialize)]
pub struct ScanCancelBody {
    pub client: LocalClient,
}

/// 请求体：是否强制重读成绩数据库。
#[derive(Deserialize)]
pub struct ScoresRefreshBody {
    #[serde(default)]
    pub force: bool,
}

/// 请求体：批量谱面存在性查询；`client` 缺省时同时检查两个客户端。
#[derive(Deserialize)]
pub struct PresenceBody {
    pub ids: Vec<i32>,
    pub client: Option<LocalClient>,
}

/// 请求体：随机抽取谱面集的条件。
#[derive(Deserialize)]
pub struct PickRandomBody {
    pub query: BeatmapQuery,
    #[serde(default)]
    pub exclude_set_key: Option<String>,
}

/// 请求体：按资源 ID 读取单个谱面或皮肤资源。
#[derive(Deserialize)]
pub struct ResourceBody {
    pub client: LocalClient,
    pub resource_id: String,
}

/// 请求体：谱面背景读取（`size` 缺省为缩略图）。
#[derive(Deserialize)]
pub struct BackgroundBody {
    pub client: LocalClient,
    pub resource_id: String,
    pub size: Option<BackgroundSize>,
}

/// 请求体：按集合键与规则集读取完整谱面集。
#[derive(Deserialize)]
pub struct BeatmapSetGetBody {
    pub client: LocalClient,
    pub set_key: String,
    pub ruleset: Ruleset,
}

/// 请求体：谱面集导出目标目录。
#[derive(Deserialize)]
pub struct BeatmapSetExportBody {
    pub client: LocalClient,
    pub set_key: String,
    pub out_dir: String,
}

/// 请求体：皮肤资源预览。
#[derive(Deserialize)]
pub struct SkinAssetBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
    pub asset_resource_id: String,
}

/// 请求体：皮肤资源替换。
#[derive(Deserialize)]
pub struct SkinAssetReplaceBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
    pub asset_resource_id: String,
    pub replacement_path: String,
    pub save_as_new: bool,
    pub new_skin_name: Option<String>,
}

/// 请求体：皮肤导出目标目录。
#[derive(Deserialize)]
pub struct SkinExportBody {
    pub client: LocalClient,
    pub skin_resource_id: String,
    pub out_dir: String,
}

/// 请求体：要导入 stable Songs 目录的 `.osz` 曲包路径列表。
#[derive(Deserialize)]
pub struct ImportArchivesBody {
    pub archive_paths: Vec<String>,
}

/// 曲包导入结果：成功处理数（含“已安装而跳过”）与逐包失败描述。
#[derive(Serialize)]
pub struct ImportArchivesResult {
    pub imported: usize,
    pub failures: Vec<String>,
}

/// 把路径或查询参数中的 client 字符串解析为 `LocalClient`。
fn parse_client(value: &str) -> CommandResult<LocalClient> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|_| CommandError::invalid_args("client", "必须是 stable 或 lazer"))
}

/// 返回各客户端索引缓存的存储状态。
pub async fn get_storage(
    State(core): State<Arc<Core>>,
) -> Result<Json<Vec<LocalLibraryStorageStatus>>, ApiError> {
    Ok(Json(
        local_analysis::get_local_library_storage_status(&core).await?,
    ))
}

/// 恢复缺失客户端的缓存索引并迁移到 SQLite 存储。
pub async fn migrate(
    State(core): State<Arc<Core>>,
) -> Result<Json<Vec<LocalLibraryStorageStatus>>, ApiError> {
    Ok(Json(
        local_analysis::migrate_local_library_database(&core).await?,
    ))
}

/// 返回 stable / lazer 两个数据源的探测状态。
pub async fn get_sources(
    State(core): State<Arc<Core>>,
) -> Result<Json<Vec<LocalSourceStatus>>, ApiError> {
    Ok(Json(local_analysis::get_local_sources(&core).await?))
}

/// 手动指定客户端目录；路径必须通过探测校验。
pub async fn set_source(
    State(core): State<Arc<Core>>,
    Path(client): Path<String>,
    ApiJson(body): ApiJson<SourcePathBody>,
) -> Result<Json<LocalSourceStatus>, ApiError> {
    let client = parse_client(&client)?;
    Ok(Json(
        local_analysis::set_local_source(&core, client, body.path).await?,
    ))
}

/// 清除手动覆盖，恢复自动探测。
pub async fn reset_source(
    State(core): State<Arc<Core>>,
    Path(client): Path<String>,
) -> Result<Json<LocalSourceStatus>, ApiError> {
    let client = parse_client(&client)?;
    Ok(Json(
        local_analysis::reset_local_source(&core, client).await?,
    ))
}

/// 读取索引后台加载阶段与各客户端状态（同步服务，卸载到阻塞池执行）。
pub async fn get_index_status(
    State(core): State<Arc<Core>>,
) -> Result<Json<LocalIndexLoadStatus>, ApiError> {
    let status = tasks::blocking_io("get_local_index_status", move || {
        local_analysis::get_local_index_status(&core)
    })
    .await??;
    Ok(Json(status))
}

/// 读取该客户端最近一次扫描的库汇总；未扫描时为 null（同步服务，卸载到阻塞池）。
pub async fn get_summary(
    State(core): State<Arc<Core>>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<Option<LocalLibrarySummary>>, ApiError> {
    let client = params::required_query(raw_query, "client")?;
    let client = parse_client(&client)?;
    let summary = tasks::blocking_io("get_local_summary", move || {
        local_analysis::get_local_summary(&core, client)
    })
    .await??;
    Ok(Json(summary))
}

/// 扫描指定客户端并重建索引；进度经事件总线推送。
pub async fn scan(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ScanBody>,
) -> Result<Json<LocalLibrarySummary>, ApiError> {
    Ok(Json(
        local_analysis::scan_local_source(&core, body.client, body.force).await?,
    ))
}

/// 请求取消指定客户端正在进行的扫描（同步服务，卸载到阻塞池）。
pub async fn cancel_scan(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ScanCancelBody>,
) -> Result<Json<()>, ApiError> {
    tasks::blocking_io("cancel_local_scan", move || {
        local_analysis::cancel_local_scan(&core, body.client)
    })
    .await??;
    Ok(Json(()))
}

/// 刷新本地成绩库。
pub async fn refresh_scores(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ScoresRefreshBody>,
) -> Result<Json<local_scores::ScoreStatus>, ApiError> {
    Ok(Json(
        local_scores::refresh_local_scores(&core, body.force).await?,
    ))
}

/// 批量查询谱面 ID 的本地存在状态。
pub async fn beatmap_presence(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<PresenceBody>,
) -> Result<Json<Vec<LocalBeatmapPresence>>, ApiError> {
    Ok(Json(
        local_analysis::query_local_beatmap_presence(&core, body.ids, body.client).await?,
    ))
}

/// 按筛选、排序与分页条件查询本地谱面列表。
pub async fn query_beatmaps(
    State(core): State<Arc<Core>>,
    ApiJson(query): ApiJson<BeatmapQuery>,
) -> Result<Json<Page<LocalBeatmapSummary>>, ApiError> {
    Ok(Json(
        local_analysis::query_local_beatmaps(&core, query).await?,
    ))
}

/// 按条件查询谱面集分页列表。
pub async fn query_beatmap_sets(
    State(core): State<Arc<Core>>,
    ApiJson(query): ApiJson<BeatmapQuery>,
) -> Result<Json<Page<LocalBeatmapSetSummary>>, ApiError> {
    Ok(Json(
        local_analysis::query_local_beatmap_sets(&core, query).await?,
    ))
}

/// 在满足查询条件的谱面集中随机抽取一个。
pub async fn pick_random(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<PickRandomBody>,
) -> Result<Json<Option<LocalBeatmapSetSummary>>, ApiError> {
    Ok(Json(
        local_analysis::pick_random_local_beatmap_set(&core, body.query, body.exclude_set_key)
            .await?,
    ))
}

/// 获取去重后的背景图样本。
pub async fn get_artwork_sample(
    State(core): State<Arc<Core>>,
) -> Result<Json<Vec<LocalArtwork>>, ApiError> {
    Ok(Json(local_analysis::get_local_artwork_sample(&core).await?))
}

/// 读取单张谱面详情。
pub async fn beatmap_detail(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ResourceBody>,
) -> Result<Json<LocalBeatmapDetail>, ApiError> {
    Ok(Json(
        local_analysis::get_local_beatmap_detail(&core, body.client, body.resource_id).await?,
    ))
}

/// 获取谱面文件的磁盘路径。
pub async fn beatmap_path(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ResourceBody>,
) -> Result<Json<String>, ApiError> {
    Ok(Json(
        local_analysis::get_local_beatmap_path(&core, body.client, body.resource_id).await?,
    ))
}

/// 读取谱面背景缩略图（data URL）。
pub async fn beatmap_background(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<BackgroundBody>,
) -> Result<Json<Option<String>>, ApiError> {
    Ok(Json(
        local_analysis::get_local_beatmap_background(
            &core,
            body.client,
            body.resource_id,
            body.size,
        )
        .await?,
    ))
}

/// 读取谱面音频载荷。
pub async fn beatmap_audio(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ResourceBody>,
) -> Result<Json<LocalBeatmapAudioPayload>, ApiError> {
    Ok(Json(
        local_analysis::get_local_beatmap_audio(&core, body.client, body.resource_id).await?,
    ))
}

/// 按 `set_key` 与规则集获取完整谱面集汇总。
pub async fn get_beatmap_set(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<BeatmapSetGetBody>,
) -> Result<Json<LocalBeatmapSetSummary>, ApiError> {
    Ok(Json(
        local_analysis::get_local_beatmap_set(&core, body.client, body.set_key, body.ruleset)
            .await?,
    ))
}

/// 将谱面集导出为 `.osz` 文件并返回导出路径。
pub async fn export_beatmap_set(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<BeatmapSetExportBody>,
) -> Result<Json<String>, ApiError> {
    Ok(Json(
        local_analysis::export_local_beatmap_set(&core, body.client, body.set_key, body.out_dir)
            .await?,
    ))
}

/// 按条件查询皮肤分页列表。
pub async fn query_skins(
    State(core): State<Arc<Core>>,
    ApiJson(query): ApiJson<SkinQuery>,
) -> Result<Json<Page<LocalSkinSummary>>, ApiError> {
    Ok(Json(local_analysis::query_local_skins(&core, query).await?))
}

/// 读取皮肤详情。
pub async fn skin_detail(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ResourceBody>,
) -> Result<Json<LocalSkinDetail>, ApiError> {
    Ok(Json(
        local_analysis::get_local_skin_detail(&core, body.client, body.resource_id).await?,
    ))
}

/// 枚举皮肤内可预览的图片与音效资源。
pub async fn skin_preview(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ResourceBody>,
) -> Result<Json<LocalSkinPreview>, ApiError> {
    Ok(Json(
        local_analysis::get_local_skin_preview(&core, body.client, body.resource_id).await?,
    ))
}

/// 读取皮肤单个资源（data URL）。
pub async fn skin_asset(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<SkinAssetBody>,
) -> Result<Json<LocalSkinAssetPayload>, ApiError> {
    Ok(Json(
        local_analysis::get_local_skin_asset(
            &core,
            body.client,
            body.skin_resource_id,
            body.asset_resource_id,
        )
        .await?,
    ))
}

/// 替换 stable 皮肤中的单个资源。
pub async fn replace_skin_asset(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<SkinAssetReplaceBody>,
) -> Result<Json<()>, ApiError> {
    local_analysis::replace_local_skin_asset(
        &core,
        body.client,
        body.skin_resource_id,
        body.asset_resource_id,
        body.replacement_path,
        body.save_as_new,
        body.new_skin_name,
    )
    .await?;
    Ok(Json(()))
}

/// 将皮肤导出为 `.osk` 文件并返回导出路径。
pub async fn export_skin(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<SkinExportBody>,
) -> Result<Json<String>, ApiError> {
    Ok(Json(
        local_analysis::export_local_skin(&core, body.client, body.skin_resource_id, body.out_dir)
            .await?,
    ))
}

/// 批量校验 `.osz` 曲包并解压进 stable Songs 目录（同步服务，卸载到阻塞池）。
pub async fn import_archives(
    State(core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ImportArchivesBody>,
) -> Result<Json<ImportArchivesResult>, ApiError> {
    let (imported, failures) = tasks::blocking_io("import_archives_into_stable_songs", move || {
        beatmap_import::import_archives_into_stable_songs(&core, &body.archive_paths)
    })
    .await??;
    Ok(Json(ImportArchivesResult { imported, failures }))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use crate::server::test_support::{get, json_request, response_json, test_router};

    /// 新鲜数据目录上没有任何索引，也不运行真实扫描：需要索引的路由
    /// 断言服务自身的 `LOCAL_SCAN_REQUIRED` 校验（同时证明路由可达）。
    #[tokio::test]
    async fn query_routes_require_a_completed_scan_on_a_fresh_directory() {
        let (router, _dir) = test_router();
        for uri in [
            "/v1/library/beatmaps/query",
            "/v1/library/beatmap_sets/query",
            "/v1/library/beatmap_sets/pick_random",
            "/v1/library/skins/query",
        ] {
            let body = if uri.contains("pick_random") {
                r#"{"query":{}}"#
            } else {
                "{}"
            };
            let response = json_request(&router, Method::POST, uri, body).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                response_json(response).await["code"],
                "LOCAL_SCAN_REQUIRED",
                "{uri}"
            );
        }
    }

    /// 单资源读取路由同样要求先完成扫描；导出目标目录指向临时目录，
    /// 校验失败时不会写出任何文件。
    #[tokio::test]
    async fn resource_routes_require_a_completed_scan_on_a_fresh_directory() {
        let (router, dir) = test_router();
        let temp = dir.path().to_string_lossy().replace('\\', "/");
        let bodies = [
            (
                "/v1/library/beatmaps/detail",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/beatmaps/path",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/beatmaps/background",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/beatmaps/audio",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/beatmap_sets/get",
                json!({"client":"stable","set_key":"x","ruleset":"osu"}),
            ),
            (
                "/v1/library/beatmap_sets/export",
                json!({"client":"stable","set_key":"x","out_dir":temp}),
            ),
            (
                "/v1/library/skins/detail",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/skins/preview",
                json!({"client":"stable","resource_id":"x"}),
            ),
            (
                "/v1/library/skins/asset",
                json!({"client":"stable","skin_resource_id":"x","asset_resource_id":"y"}),
            ),
            (
                "/v1/library/skins/asset/replace",
                json!({"client":"stable","skin_resource_id":"x","asset_resource_id":"y","replacement_path":temp,"save_as_new":false}),
            ),
            (
                "/v1/library/skins/export",
                json!({"client":"stable","skin_resource_id":"x","out_dir":temp}),
            ),
        ];
        for (uri, body) in bodies {
            let response = json_request(&router, Method::POST, uri, &body.to_string()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                response_json(response).await["code"],
                "LOCAL_SCAN_REQUIRED",
                "{uri}"
            );
        }
    }

    // 不在测试中运行真实扫描与真实成绩读取：坏请求体即可证明路由可达（非 404）。
    #[tokio::test]
    async fn scan_and_scores_routes_reject_a_broken_body() {
        let (router, _dir) = test_router();
        for uri in ["/v1/library/scan", "/v1/library/scores/refresh"] {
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
    async fn import_rejects_a_broken_body() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/library/import", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    /// 空列表不触碰任何文件：stable 来源不可用（本机未安装或探测失败）时
    /// 服务直接报 `COLLECTION_SOURCE_UNAVAILABLE`；探测到有效 stable 时
    /// 返回 `imported=0、failures=[]`，两者都证明导入入口只做来源校验。
    #[tokio::test]
    async fn import_with_empty_paths_only_checks_the_stable_source() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/library/import",
            r#"{"archive_paths":[]}"#,
        )
        .await;
        match response.status() {
            StatusCode::BAD_REQUEST => {
                assert_eq!(
                    response_json(response).await["code"],
                    "COLLECTION_SOURCE_UNAVAILABLE"
                );
            }
            StatusCode::OK => {
                let value = response_json(response).await;
                assert_eq!(value["imported"], 0);
                assert_eq!(value["failures"], json!([]));
            }
            status => panic!("import 返回了意外的状态码：{status}"),
        }
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/library/beatmaps/query",
            "{not json",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn unknown_client_in_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/library/beatmap_presence",
            r#"{"ids":[],"client":"wii"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn unknown_client_in_path_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::DELETE, "/v1/library/sources/wii", "").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn missing_client_query_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/summary").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn unknown_client_in_query_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/summary?client=wii").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn fresh_index_status_is_an_object() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/index_status").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert!(value.is_object());
        assert_eq!(value["phase"], "loading");
    }

    #[tokio::test]
    async fn fresh_storage_reports_two_unscanned_clients() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/storage").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        let entries = value.as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry["storage"] == "unscanned"));
    }

    #[tokio::test]
    async fn fresh_migrate_reports_two_unscanned_clients() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/library/migrate", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value.as_array().unwrap().len(), 2);
    }

    // 探测结果依赖本机安装情况：只断言状态码与数组形状。
    #[tokio::test]
    async fn sources_are_returned_as_an_array() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/sources").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn fresh_summary_is_null() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/summary?client=stable").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await, serde_json::Value::Null);
    }

    #[tokio::test]
    async fn fresh_presence_with_empty_ids_is_empty() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/library/beatmap_presence",
            r#"{"ids":[]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await, json!([]));
    }

    #[tokio::test]
    async fn fresh_artwork_sample_is_empty() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/library/artwork_sample").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await, json!([]));
    }

    #[tokio::test]
    async fn cancel_scan_without_a_running_scan_is_null() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/library/scan/cancel",
            r#"{"client":"stable"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response_json(response).await, serde_json::Value::Null);
    }

    #[tokio::test]
    async fn setting_a_missing_directory_is_rejected() {
        let (router, dir) = test_router();
        let missing = dir
            .path()
            .join("missing-osu-directory")
            .to_string_lossy()
            .replace('\\', "/");
        // 用 json! 组装请求体，避免 Windows 路径的反斜杠破坏 JSON 转义。
        let body = json!({ "path": missing }).to_string();
        let response =
            json_request(&router, Method::PUT, "/v1/library/sources/stable", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "INVALID_LOCAL_SOURCE"
        );
    }

    #[tokio::test]
    async fn reset_source_on_a_fresh_directory_returns_the_client_status() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::DELETE, "/v1/library/sources/stable", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["client"], "stable");
        assert_eq!(value["configured_path"], serde_json::Value::Null);
    }
}
