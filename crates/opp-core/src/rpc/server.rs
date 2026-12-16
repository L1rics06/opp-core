//! 本地 JSON-RPC 服务（cargo feature `server`）。
//
// **鉴权、Origin/Host 校验与数据目录锁在后续阶段加入。在它们加入之前，不得有任何二进制绑定并对外提供这个服务。**

use std::future::Future;
use std::marker::PhantomData;

use crate::rpc::OpRegistry;

/// 本地 JSON-RPC 服务容器。
pub struct Server<C> {
    // Phase 0 骨架：真实字段由实现阶段填充。
    _inner: PhantomData<C>,
}

impl<C: Send + Sync + 'static> Server<C> {
    pub fn new(core: std::sync::Arc<C>, registry: std::sync::Arc<OpRegistry<C>>) -> Self {
        let _ = (core, registry);
        todo!()
    }

    /// 路由表，可配合 `tower::ServiceExt::oneshot` 做单测。
    pub fn router(&self) -> axum::Router {
        todo!()
    }

    /// 绑定并服务到 `shutdown` 完成（优雅关闭）。
    pub async fn run(
        self,
        bind: std::net::SocketAddr,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let _ = (bind, shutdown);
        todo!()
    }
}
