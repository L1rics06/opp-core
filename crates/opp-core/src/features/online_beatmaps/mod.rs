//! 在线谱面搜索、详情查询、下载与本地导入。

// 前后端数据契约：搜索筛选、下载请求、结果汇总与进度事件。
pub mod models;
// 多镜像下载源注册表：镜像 URL 映射、统一限速取消与健康探测。
pub mod providers;
// 官方搜索参数构造、目标目录处理与进度事件工具。
mod tools;
// 多镜像单文件下载、压缩包校验与级联切换。
pub mod download;
// 受限并发的批量下载执行器：失败重试与协作式取消。
mod batch;
// 在线谱面背景图缓存。
mod artwork_cache;
// 业务命令层：搜索、收集、详情、背景图、镜像状态、批量下载与取消。
mod commands;

// `Core` 持有的共享类型。
pub use artwork_cache::OnlineArtworkCache;
pub use providers::ProviderRegistry;
// 业务命令函数同时供宿主命令层与 HTTP 接口调用。
pub use commands::*;
pub use models::{
    BeatmapDownloadItem, BeatmapDownloadProgress, BeatmapDownloadRequest, BeatmapDownloadResult,
};
pub(crate) use tools::MAX_BATCH_ITEMS;
