//! HTTP 接口与 WebSocket 事件（cargo feature `server`）。
//
// 对外服务必须经过令牌校验与本机校验；只有 `Server::new`（无令牌）仅供进程内测试使用。

mod account;
mod auth;
mod error;
mod events;
mod guard;
mod local_database;
mod local_library;
mod obs;
mod osekai;
mod otd;
mod params;
mod playlists;
mod settings;
mod similarity;
mod skin_workshop;
mod system;
mod tools;
mod tools_lazer;
mod tosu;
mod translation;

#[cfg(test)]
mod test_support;

pub use error::{ApiError, ApiJson};

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    Extension, Router, middleware,
    routing::{delete, get, post, put},
};

use crate::Core;

/// 本地 HTTP 服务：把 `Core` 的能力以 JSON 接口对外提供。
pub struct Server {
    core: Arc<Core>,
    token: Option<Arc<str>>,
}

impl Server {
    /// 构造不带访问令牌的服务，仅供进程内测试使用。
    pub fn new(core: Arc<Core>) -> Self {
        Self { core, token: None }
    }

    /// 所有 `/v1` 请求与 WebSocket 连接都必须携带访问令牌。
    pub fn with_token(core: Arc<Core>, token: Arc<str>) -> Self {
        Self {
            core,
            token: Some(token),
        }
    }

    /// 路由表，可配合 `tower::ServiceExt::oneshot` 做单测。
    pub fn router(&self) -> Router {
        let mut api = Router::new()
            .route("/capabilities", get(system::capabilities))
            .route("/feature-availability", get(system::feature_availability))
            .route("/account", get(account::get_auth_status))
            .route(
                "/account/oauth",
                post(account::begin_oauth).delete(account::cancel_oauth),
            )
            .route("/account/credentials", put(account::save_credentials))
            .route("/account/disconnect", post(account::disconnect))
            .route("/account/profile", get(account::get_own_profile))
            .route("/account/scores", get(account::get_scores))
            .route("/account/cache", delete(account::clear_cache))
            .route("/account/avatar", post(account::resolve_avatar))
            .route(
                "/settings",
                get(settings::get_settings).put(settings::update_settings),
            )
            .route("/settings/onboarding", post(settings::mark_onboarding))
            .route(
                "/settings/onboarding/{page_id}",
                post(settings::mark_page_onboarding),
            )
            .route("/osekai/medals", get(osekai::get_medals))
            .route("/osekai/medals/{medal_id}", get(osekai::get_medal_detail))
            .route(
                "/osekai/medals/{medal_id}/beatmaps",
                get(osekai::get_medal_beatmaps),
            )
            .route("/playlists", get(playlists::fetch_music_playlist))
            .route(
                "/playlists/netease/{playlist_id}",
                get(playlists::fetch_netease_playlist),
            )
            .route("/tools/mania/convert", post(tools::convert_mania_beatmaps))
            .route(
                "/tools/mania/lanes/inspect",
                post(tools::inspect_mania_lanes),
            )
            .route("/tools/mania/lanes/reduce", post(tools::reduce_mania_lanes))
            .route("/tools/pp", post(tools::calculate_beatmap_pp))
            .route("/trainer/generate", post(tools::generate_trainer_beatmap))
            .route("/otd", get(otd::get_status))
            .route("/otd/executable", put(otd::set_executable))
            .route("/otd/start", post(otd::start))
            .route("/otd/stop", post(otd::stop))
            .route("/otd/backup", post(otd::backup))
            .route("/tosu", get(tosu::get_status))
            .route("/tosu/logs", get(tosu::get_logs))
            .route("/tosu/executable", put(tosu::set_executable))
            .route("/tosu/lyrics_executable", put(tosu::set_lyrics_executable))
            .route("/tosu/start", post(tosu::start))
            .route("/tosu/stop", post(tosu::stop))
            .route("/obs", get(obs::get_status))
            .route("/obs/connection", put(obs::save_connection))
            .route("/obs/scenes", get(obs::get_scenes))
            .route("/obs/refresh", post(obs::refresh_selected))
            .route("/translation/texts", post(translation::translate_texts))
            .route("/translation/credential", put(translation::set_credential))
            .route("/translation/test", post(translation::test_connection))
            .route("/local_database", get(local_database::get_status))
            .route(
                "/local_database/initialize",
                post(local_database::initialize),
            )
            .route("/local_database/retry", post(local_database::retry))
            .route("/local_database/locate", post(local_database::locate))
            .route("/library/storage", get(local_library::get_storage))
            .route("/library/migrate", post(local_library::migrate))
            .route("/library/sources", get(local_library::get_sources))
            .route(
                "/library/sources/{client}",
                put(local_library::set_source).delete(local_library::reset_source),
            )
            .route(
                "/library/index_status",
                get(local_library::get_index_status),
            )
            .route("/library/summary", get(local_library::get_summary))
            .route("/library/scan", post(local_library::scan))
            .route("/library/scan/cancel", post(local_library::cancel_scan))
            .route(
                "/library/scores/refresh",
                post(local_library::refresh_scores),
            )
            .route(
                "/library/beatmap_presence",
                post(local_library::beatmap_presence),
            )
            .route(
                "/library/beatmaps/query",
                post(local_library::query_beatmaps),
            )
            .route(
                "/library/beatmap_sets/query",
                post(local_library::query_beatmap_sets),
            )
            .route(
                "/library/beatmap_sets/pick_random",
                post(local_library::pick_random),
            )
            .route(
                "/library/artwork_sample",
                get(local_library::get_artwork_sample),
            )
            .route(
                "/library/beatmaps/detail",
                post(local_library::beatmap_detail),
            )
            .route("/library/beatmaps/path", post(local_library::beatmap_path))
            .route(
                "/library/beatmaps/background",
                post(local_library::beatmap_background),
            )
            .route(
                "/library/beatmaps/audio",
                post(local_library::beatmap_audio),
            )
            .route(
                "/library/beatmap_sets/get",
                post(local_library::get_beatmap_set),
            )
            .route(
                "/library/beatmap_sets/export",
                post(local_library::export_beatmap_set),
            )
            .route("/library/skins/query", post(local_library::query_skins))
            .route("/library/skins/detail", post(local_library::skin_detail))
            .route("/library/skins/preview", post(local_library::skin_preview))
            .route("/library/skins/asset", post(local_library::skin_asset))
            .route(
                "/library/skins/asset/replace",
                post(local_library::replace_skin_asset),
            )
            .route("/library/skins/export", post(local_library::export_skin))
            .route("/library/import", post(local_library::import_archives))
            .route("/skin_workshop/package", post(skin_workshop::open_package))
            .route("/skin_workshop/action", post(skin_workshop::execute_action))
            .route("/skin_workshop/preset", post(skin_workshop::execute_preset))
            .route("/skin_workshop/tree", post(skin_workshop::get_tree))
            .route(
                "/skin_workshop/part_preview",
                post(skin_workshop::get_part_preview),
            )
            .route("/skin_workshop/asset", post(skin_workshop::get_asset))
            .route("/skin_workshop/config", post(skin_workshop::get_config))
            .route("/lazer/disk_usage", get(tools_lazer::disk_usage))
            .route("/lazer/dedupe", post(tools_lazer::dedupe))
            .route("/lazer/dedupe/cancel", post(tools_lazer::cancel_dedupe))
            .route(
                "/similarity/index_status",
                get(similarity::get_index_status),
            )
            .route("/similarity/index", put(similarity::configure_index))
            .route("/similarity/query", post(similarity::query))
            .route("/similarity/recommend", post(similarity::recommend))
            .route("/events", get(events::events_ws))
            .route_layer(middleware::from_fn_with_state(
                Arc::clone(&self.core),
                guard::running,
            ));
        if let Some(token) = &self.token {
            api = api.route_layer(middleware::from_fn_with_state(
                Arc::clone(token),
                auth::require_token,
            ));
        }
        Router::new()
            .route("/healthz", get(system::healthz))
            .nest(
                "/v1",
                api.layer(Extension(self.token.clone()))
                    .layer(middleware::from_fn(guard::loopback_only)),
            )
            .with_state(Arc::clone(&self.core))
    }

    /// 绑定监听地址，返回可查询实际端口的已绑定服务。
    pub async fn bind(self, addr: SocketAddr) -> std::io::Result<BoundServer> {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        Ok(BoundServer {
            listener,
            router: self.router(),
        })
    }

    /// 绑定并服务到 `shutdown` 完成（优雅关闭）。
    pub async fn run(
        self,
        bind: SocketAddr,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        self.bind(bind).await?.serve(shutdown).await
    }
}

/// 已绑定监听端口的 HTTP 服务。
pub struct BoundServer {
    listener: tokio::net::TcpListener,
    router: Router,
}

impl BoundServer {
    /// 实际监听地址（绑定 `127.0.0.1:0` 时端口由系统分配）。
    pub fn local_addr(&self) -> SocketAddr {
        self.listener
            .local_addr()
            .expect("监听地址在绑定成功后必然可查")
    }

    /// 服务请求到 `shutdown` 完成（优雅关闭）。
    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        axum::serve(self.listener, self.router)
            .with_graceful_shutdown(shutdown)
            .await
    }
}
