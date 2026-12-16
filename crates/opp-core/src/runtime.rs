//! 全局执行器：宿主安装的运行时，或 core 自建的多线程运行时。

/// 安装宿主提供的运行时句柄。必须在第一次使用之前调用；之后的调用只记一条 warn 日志。
pub fn install(handle: tokio::runtime::Handle) {
    let _ = handle;
    todo!()
}

/// 宿主是否已安装句柄。
pub fn is_installed() -> bool {
    todo!()
}

/// 当前生效的句柄：宿主安装的，或 core 自建的多线程运行时。
pub fn handle() -> &'static tokio::runtime::Handle {
    todo!()
}

pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    // 骨架占位：`let _ =` 对 Future 会触发 clippy::let_underscore_future。
    std::mem::drop(future);
    todo!()
}

pub fn spawn_blocking<F, R>(func: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let _ = func;
    todo!()
}
