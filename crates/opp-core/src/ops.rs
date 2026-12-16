//! 进程内 op 注册表。

/// 全部已登记 op 的注册表，进程内惰性构建一次。
pub fn registry() -> &'static crate::rpc::OpRegistry<crate::Core> {
    static REGISTRY: std::sync::OnceLock<crate::rpc::OpRegistry<crate::Core>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(build)
}

/// 便捷分发。
pub async fn dispatch(
    core: std::sync::Arc<crate::Core>,
    name: &str,
    args: serde_json::Value,
) -> crate::rpc::OpResult {
    registry().dispatch(core, name, args).await
}

/// 构建进程内注册表；各 feature 的 op 登记在后续阶段加入。
fn build() -> crate::rpc::OpRegistry<crate::Core> {
    #[cfg(test)]
    let registry = {
        let mut registry = crate::rpc::OpRegistry::new();
        crate::op_macro_tests::register_ops(&mut registry);
        registry
    };
    #[cfg(not(test))]
    let registry = crate::rpc::OpRegistry::new();
    registry
}
