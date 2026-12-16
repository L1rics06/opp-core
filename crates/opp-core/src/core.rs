/// 后端服务容器。
pub struct Core {
    /// 宿主提供的应用数据目录。
    pub data_dir: std::path::PathBuf,
    /// 持久化状态（设置、缓存、引导记录）。
    pub store: std::sync::Arc<crate::infrastructure::storage::StateStore>,
}

impl Core {
    /// 装配核心服务；同步执行，由宿主在启动阶段调用。
    pub fn new(data_dir: &std::path::Path) -> crate::error::CommandResult<Self> {
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            store: std::sync::Arc::new(crate::infrastructure::storage::StateStore::load(data_dir)?),
        })
    }
}
