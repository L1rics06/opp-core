//! 歌单接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, RawQuery, State};

use crate::Core;
use crate::domain::MusicPlaylist;
use crate::features;
use crate::infrastructure::logging::{finish_span, global};

use super::{ApiError, params};

/// 按分享链接拉取公开歌单（网易云 / QQ 音乐 / Apple Music）。
pub async fn fetch_music_playlist(
    State(_core): State<Arc<Core>>,
    RawQuery(raw_query): RawQuery,
) -> Result<Json<MusicPlaylist>, ApiError> {
    let link = params::required_query(raw_query, "link")?;
    let span = global().map(|logger| logger.operation("music_playlists", "fetch_music_playlist"));
    let result = features::music_playlists::fetch_playlist(&link, span.as_ref()).await;
    Ok(Json(finish_span(span, result)?))
}

/// 按歌单 ID 拉取网易云歌单。
pub async fn fetch_netease_playlist(
    State(_core): State<Arc<Core>>,
    Path(playlist_id): Path<String>,
) -> Result<Json<MusicPlaylist>, ApiError> {
    Ok(Json(
        features::netease_playlist::fetch_playlist(&playlist_id).await?,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use crate::server::test_support::{get, response_json, test_router};

    // 快乐路径需要访问歌单平台的公网接口，不做联网测试。

    #[tokio::test]
    async fn missing_link_query_is_invalid_args() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/playlists").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = response_json(response).await;
        assert_eq!(value["code"], "INVALID_ARGS");
        assert!(value["message"].as_str().unwrap().contains("link"));
    }

    #[tokio::test]
    async fn invalid_netease_playlist_id_uses_service_error_code() {
        let (router, _dir) = test_router();
        let response = get(&router, "/v1/playlists/netease/abc").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = response_json(response).await;
        assert_eq!(value["code"], "NETEASE_INVALID_PLAYLIST_ID");
    }
}
