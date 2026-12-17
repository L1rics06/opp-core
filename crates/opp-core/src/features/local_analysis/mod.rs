//! 本地 osu! 谱面与皮肤资源扫描、索引和查询。

// lazer `client.realm` Realm 数据库的快照式读取（谱面集、皮肤、成绩表）。
pub mod lazer_realm;
// 与前端共享的领域模型和序列化契约。
pub mod models;
// 按校验和导出本地谱面集与目录递归复制，供 lazer 导出打包使用。
pub mod export;
// 音乐播放资源描述符；索引被释放后仍可独立使用。
pub mod music;
// `.osu` 谱面与 `skin.ini` 解析、难度与 strain 计算。
pub mod parser;
// 扫描、索引、查询与资源访问的业务编排（目录模块）。
pub mod service;
// stable / lazer 安装与数据目录探测及用户覆盖路径持久化。
pub mod sources;

pub use export::copy_local_beatmaps;
// 供宿主的测试搭建临时谱面目录。
pub use export::copy_directory;
pub use models::BeatmapQuery;
pub use models::{
    LocalBeatmapSummary, LocalClient, LocalPresenceState, LocalSkinSummary, SkinQuery, SkinSort,
    SortDirection, StrainAnalysis, StrainSeries,
};
// 供宿主的测试构造谱面摘要。
pub use models::LocalResourceRef;
pub use music::{MusicAsset, MusicCandidate};
pub use service::LocalAnalysisService;
// 供宿主命令层与 HTTP 接口共用的线程池卸载操作入口。
pub use service::operations::*;
/// 供收藏等功能做轻量联表的谱面资源元组：
/// `(beatmap_md5, 谱面摘要, tags, source)`，不触发 `.osu` 重读。
pub type CollectionResource = (Option<String>, LocalBeatmapSummary, String, String);
