//! mania 谱面工具接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use crate::Core;
use crate::features::trainer::{self, TrainerRequest, TrainerResult};
use crate::infrastructure::tasks;
use crate::tools;
use crate::tools::mania_lanes::ManiaLaneChart;
use crate::tools::models::ManiaConversionResult;
use crate::tools::pp_calc::{BeatmapCalculationRequest, BeatmapCalculationResult};

use super::{ApiError, ApiJson};

/// 请求体：待转换的 `.mcz` 文件路径列表。
#[derive(Deserialize)]
pub struct ManiaConvertBody {
    pub paths: Vec<String>,
}

/// 请求体：单个谱面文件路径。
#[derive(Deserialize)]
pub struct ManiaInspectBody {
    pub path: String,
}

/// 请求体：谱面文件路径与要保留的轨道编号。
#[derive(Deserialize)]
pub struct ManiaReduceBody {
    pub path: String,
    pub keep: Vec<usize>,
}

/// 批量转换 `.mcz` 到 `.osz`，逐文件返回结果。
pub async fn convert_mania_beatmaps(
    State(_core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ManiaConvertBody>,
) -> Result<Json<ManiaConversionResult>, ApiError> {
    Ok(Json(
        tools::mania_converter::convert_mania_beatmaps(body.paths).await?,
    ))
}

/// 解析谱面的轨道分布。
pub async fn inspect_mania_lanes(
    State(_core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ManiaInspectBody>,
) -> Result<Json<ManiaLaneChart>, ApiError> {
    Ok(Json(
        tools::mania_converter::inspect_mania_lanes(body.path).await?,
    ))
}

/// 按保留轨道生成删轨谱面副本，返回新文件路径。
pub async fn reduce_mania_lanes(
    State(_core): State<Arc<Core>>,
    ApiJson(body): ApiJson<ManiaReduceBody>,
) -> Result<Json<String>, ApiError> {
    Ok(Json(
        tools::mania_converter::reduce_mania_lanes(body.path, body.keep).await?,
    ))
}

/// 在线下载谱面并计算指定 Mod 与成绩假设下的星数、PP 与满分 PP。
pub async fn calculate_beatmap_pp(
    State(core): State<Arc<Core>>,
    ApiJson(request): ApiJson<BeatmapCalculationRequest>,
) -> Result<Json<BeatmapCalculationResult>, ApiError> {
    Ok(Json(
        tools::pp_calc::calculate_beatmap_pp(&core, request).await?,
    ))
}

/// 按速率与难度参数把本地谱面重写为训练用谱面（同步服务，卸载到阻塞池）。
pub async fn generate_trainer_beatmap(
    State(core): State<Arc<Core>>,
    ApiJson(request): ApiJson<TrainerRequest>,
) -> Result<Json<TrainerResult>, ApiError> {
    let result = tasks::blocking_io("generate_trainer_beatmap", move || {
        trainer::generate_trainer_beatmap(&core, request)
    })
    .await??;
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};

    use crate::server::test_support::{json_request, response_json, test_router};

    // 快乐路径需要真实的 .mcz / .osu 谱面文件或在线下载，不做文件级与联网测试。

    #[tokio::test]
    async fn empty_paths_are_rejected_without_conversion() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/tools/mania/convert",
            r#"{"paths":[]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "NO_CONVERSION_INPUT");
    }

    #[tokio::test]
    async fn inspect_missing_file_fails_with_read_error() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/tools/mania/lanes/inspect",
            r#"{"path":"missing-chart.osu"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "MANIA_CHART_READ_FAILED"
        );
    }

    #[tokio::test]
    async fn reduce_missing_file_fails_with_read_error() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/tools/mania/lanes/reduce",
            r#"{"path":"missing-chart.osu","keep":[0,1]}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response_json(response).await["code"],
            "MANIA_CHART_READ_FAILED"
        );
    }

    #[tokio::test]
    async fn invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(
            &router,
            Method::POST,
            "/v1/tools/mania/convert",
            "{not json",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    // PP 计算快乐路径要下载 .osu 文件，只校验请求体：缺少必填字段同样报 INVALID_ARGS。
    #[tokio::test]
    async fn pp_empty_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/tools/pp", "{}").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn pp_invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/tools/pp", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    // 训练谱面生成的快乐路径需要已扫描的谱面索引与 ffmpeg，不做文件级测试；
    // 请求体校验失败发生在读取源谱面之前，不会创建任何文件。
    #[tokio::test]
    async fn trainer_invalid_json_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response =
            json_request(&router, Method::POST, "/v1/trainer/generate", "{not json").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }

    // TrainerRequest 的必填字段没有 serde 默认值：{} 在进入服务前就被拒绝。
    #[tokio::test]
    async fn trainer_empty_body_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = json_request(&router, Method::POST, "/v1/trainer/generate", "{}").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(response).await["code"], "INVALID_ARGS");
    }
}
