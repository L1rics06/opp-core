//! 全局执行器：宿主安装的运行时，或 core 自建的多线程运行时。

use std::sync::OnceLock;

enum RuntimeState {
    Installed(tokio::runtime::Handle),
    Owned(tokio::runtime::Runtime),
}

static STATE: OnceLock<RuntimeState> = OnceLock::new();

/// 安装宿主提供的运行时句柄。必须在第一次使用之前调用；之后的调用只记一条 warn 日志。
pub fn install(handle: tokio::runtime::Handle) {
    if STATE.set(RuntimeState::Installed(handle)).is_err() {
        crate::log_warn!("runtime", "运行时已初始化，忽略重复安装的句柄");
    }
}

/// 宿主是否已安装句柄。
pub fn is_installed() -> bool {
    matches!(STATE.get(), Some(RuntimeState::Installed(_)))
}

/// 当前生效的句柄：宿主安装的，或 core 自建的多线程运行时。
pub fn handle() -> &'static tokio::runtime::Handle {
    match STATE.get_or_init(|| {
        RuntimeState::Owned(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("opp-core")
                .build()
                .expect("无法创建 opp-core 私有 tokio 运行时"),
        )
    }) {
        RuntimeState::Installed(handle) => handle,
        RuntimeState::Owned(runtime) => runtime.handle(),
    }
}

pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    handle().spawn(future)
}

pub fn spawn_blocking<F, R>(func: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    handle().spawn_blocking(func)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawn_returns_output() {
        let output = spawn(async { 40 + 2 }).await.expect("任务正常结束");
        assert_eq!(output, 42);
    }

    #[tokio::test]
    async fn spawn_blocking_runs_off_caller_thread() {
        let caller = std::thread::current().id();
        let observed = spawn_blocking(move || std::thread::current().id())
            .await
            .expect("任务正常结束");
        assert_ne!(observed, caller);
    }
}
