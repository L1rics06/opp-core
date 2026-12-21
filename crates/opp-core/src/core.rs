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
    /// 共享的 Danser 渲染队列。
    pub danser: std::sync::Arc<crate::features::danser::DanserRuntime>,
    pub collections: std::sync::Arc<crate::features::collections::CollectionService>,
    pub collection_task_cancel: std::sync::atomic::AtomicBool,
    pub online_artwork: crate::features::online_beatmaps::OnlineArtworkCache,
    pub beatmap_download: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    pub romai_pools: crate::features::tournament_pools::RomaiPoolsClient,
    pub providers: crate::features::online_beatmaps::providers::ProviderRegistry,
    /// 本地库扫描、索引与查询服务。
    pub local_analysis: std::sync::Arc<crate::features::local_analysis::LocalAnalysisService>,
    /// 本地成绩只读目录。
    pub local_scores: crate::features::local_scores::LocalScoreService,
    /// 相似谱面数据集缓存运行时。
    pub similarity: std::sync::Arc<crate::features::similarity::SimilarityRuntime>,
    /// 皮肤工坊：OSK 导入、组件替换、预设迁移与原子发布。
    pub skin_workshop: std::sync::Arc<crate::features::skin_workshop::SkinWorkshopService>,
    /// tosu 进程共享运行时（托管子进程、日志与实时数据缓存）。
    pub tosu: std::sync::Arc<crate::features::tosu::TosuRuntime>,
    /// OBS WebSocket 连接状态。
    pub obs: std::sync::Arc<crate::features::obs::ObsRuntime>,
    pub(crate) lifecycle: crate::lifecycle::Lifecycle,
    // 最后释放。仍持有 Core 的直接调用者可能继续访问数据，不能在 shutdown 中提前解锁。
    pub(crate) directory: crate::infrastructure::data_dir::DirectoryAccess,
}

impl Core {
    /// 装配核心服务；同步执行，由宿主在启动阶段调用。
    pub fn new(data_dir: &std::path::Path) -> crate::error::CommandResult<Self> {
        std::fs::create_dir_all(data_dir)?;
        let directory = crate::infrastructure::data_dir::DirectoryAccess::acquire(data_dir)?;
        let mut store = crate::infrastructure::storage::StateStore::load(data_dir)?;
        store.directory = directory.clone();
        let store = std::sync::Arc::new(store);
        let mut local_database =
            crate::features::local_database::LocalDatabaseService::new(data_dir);
        local_database.directory = directory.clone();
        let local_database = std::sync::Arc::new(local_database);
        let mut collections = crate::features::collections::CollectionService::new(data_dir)?;
        collections.directory = directory.clone();
        let local_analysis = std::sync::Arc::new(
            crate::features::local_analysis::LocalAnalysisService::new(data_dir)?,
        );
        local_analysis.attach_database(std::sync::Arc::clone(&local_database))?;
        let skin_workshop =
            std::sync::Arc::new(crate::features::skin_workshop::SkinWorkshopService::new(
                data_dir,
                std::sync::Arc::clone(&local_analysis),
            )?);
        local_analysis.set_thumbnail_cache_limit_mb(store.settings_snapshot()?.cache_limit_mb)?;
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            lifecycle: Default::default(),
            directory,
            store,
            local_database,
            translation: std::sync::Arc::new(
                crate::features::translation::TranslationService::new(),
            ),
            otd: std::sync::Arc::new(crate::features::tablet_driver::OtdRuntime::default()),
            api: crate::infrastructure::osu_api::OsuApi::new()?,
            avatar_cache: crate::features::account::AvatarCache::new(data_dir)?,
            credentials: crate::features::account::CredentialStore,
            oauth: std::sync::Mutex::new(crate::features::account::OAuthRuntime::default()),
            token_refresh: tokio::sync::Mutex::new(()),
            danser: std::sync::Arc::default(),
            collections: std::sync::Arc::new(collections),
            collection_task_cancel: std::sync::atomic::AtomicBool::new(false),
            online_artwork: crate::features::online_beatmaps::OnlineArtworkCache::new(data_dir)?,
            beatmap_download: std::sync::Mutex::new(None),
            romai_pools: crate::features::tournament_pools::RomaiPoolsClient::new(data_dir)?,
            providers: crate::features::online_beatmaps::providers::ProviderRegistry::new()?,
            local_analysis,
            local_scores: crate::features::local_scores::LocalScoreService::default(),
            similarity: std::sync::Arc::new(
                crate::features::similarity::SimilarityRuntime::default(),
            ),
            skin_workshop,
            tosu: std::sync::Arc::new(crate::features::tosu::TosuRuntime::default()),
            obs: std::sync::Arc::new(crate::features::obs::ObsRuntime::default()),
        })
    }
}
