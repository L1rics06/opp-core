/// 后端服务容器。
pub struct Core {
    /// 宿主提供的应用数据目录。
    pub data_dir: std::path::PathBuf,
    /// 持久化状态（设置、缓存、引导记录）。
    pub store: std::sync::Arc<crate::infrastructure::storage::StateStore>,
    /// 用户自建本地数据库的状态机。
    pub local_database: std::sync::Arc<crate::features::local_database::LocalDatabaseService>,
    /// 聊天翻译服务（跨消息的 LRU 结果缓存）。
    pub translation: std::sync::Arc<crate::features::translation::TranslationService>,
    /// OpenTabletDriver（OTD）共享运行时。
    pub otd: std::sync::Arc<crate::features::tablet_driver::OtdRuntime>,
    /// osu! API 客户端：授权码换取令牌与刷新令牌。
    pub api: crate::infrastructure::osu_api::OsuApi,
    /// 账号头像本地缓存。
    pub avatar_cache: crate::features::account::AvatarCache,
    /// 系统凭据存储（密钥环）。
    pub credentials: crate::features::account::CredentialStore,
    /// 进行中的一次 OAuth 授权流程。
    pub oauth: std::sync::Mutex<crate::features::account::OAuthRuntime>,
    /// 令牌刷新互斥锁：并发触发刷新时只放行一个任务真正请求令牌端点。
    pub token_refresh: tokio::sync::Mutex<()>,
}

impl Core {
    /// 装配核心服务；同步执行，由宿主在启动阶段调用。
    pub fn new(data_dir: &std::path::Path) -> crate::error::CommandResult<Self> {
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            store: std::sync::Arc::new(crate::infrastructure::storage::StateStore::load(data_dir)?),
            local_database: std::sync::Arc::new(
                crate::features::local_database::LocalDatabaseService::new(data_dir),
            ),
            translation: std::sync::Arc::new(
                crate::features::translation::TranslationService::new(),
            ),
            otd: std::sync::Arc::new(crate::features::tablet_driver::OtdRuntime::default()),
            api: crate::infrastructure::osu_api::OsuApi::new()?,
            avatar_cache: crate::features::account::AvatarCache::new(data_dir)?,
            credentials: crate::features::account::CredentialStore,
            oauth: std::sync::Mutex::new(crate::features::account::OAuthRuntime::default()),
            token_refresh: tokio::sync::Mutex::new(()),
        })
    }
}
