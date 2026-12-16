//! HTTP 接口与 WebSocket 事件（cargo feature `server`）。
//
// **鉴权、Origin/Host 校验与数据目录锁在后续阶段加入。在它们加入之前，不得有任何二进制绑定并对外提供这个服务。**

mod error;
mod events;
mod settings;
mod system;

pub use error::{ApiError, ApiJson};

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    Router,
    routing::{get, post},
};

use crate::Core;

/// 本地 HTTP 服务：把 `Core` 的能力以 JSON 接口对外提供。
pub struct Server {
    core: Arc<Core>,
}

impl Server {
    pub fn new(core: Arc<Core>) -> Self {
        Self { core }
    }

    /// 路由表，可配合 `tower::ServiceExt::oneshot` 做单测。
    pub fn router(&self) -> Router {
        Router::new()
            .route("/healthz", get(system::healthz))
            .nest(
                "/v1",
                Router::new()
                    .route("/capabilities", get(system::capabilities))
                    .route("/settings", get(settings::get_settings))
                    .route("/settings/onboarding", post(settings::mark_onboarding))
                    .route(
                        "/settings/onboarding/{page_id}",
                        post(settings::mark_page_onboarding),
                    )
                    .route("/events", get(events::events_ws)),
            )
            .with_state(Arc::clone(&self.core))
    }

    /// 绑定并服务到 `shutdown` 完成（优雅关闭）。
    pub async fn run(
        self,
        bind: SocketAddr,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(bind).await?;
        axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await
    }
}
