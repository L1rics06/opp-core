//! 面向用户的业务功能模块集合。

// OAuth 登录、凭据存储与账号资料/成绩查询。
pub mod account;
// 曲包导入：校验 .osz 并解压进 stable 的 Songs 目录。
pub mod beatmap_import;
// 应用设置的读取与引导完成标记。
pub mod settings;
// 社区联机房间与赛事查询。
pub mod community;
// 本地库路径探测、扫描索引与谱面/皮肤资源访问。
pub mod local_analysis;
// 本地库数据库的定位、初始化与迁移状态。
pub mod local_database;
// 本地成绩刷新。
pub mod local_scores;
// 公开音乐歌单链接识别及来源适配。
pub mod music_playlists;
// 网易云歌单拉取与曲目解析。
pub mod netease_playlist;
// OBS WebSocket 场景联动。
pub mod obs;
// OpenTabletDriver（OTD）进程与配置管理。
pub mod tablet_driver;
// tosu 进程管理与 API 数据读取。
pub mod tosu;
// 在线谱面搜索与多镜像下载。
pub mod online_beatmaps;
// Osekai 奖章数据查询。
pub mod osekai;
// 聊天翻译：多提供方文本翻译（Google 免费端点/腾讯云/百度/OpenAI 兼容 LLM）。
pub mod translation;
// 相似谱面数据集加载、查询与推荐。
pub mod similarity;
// 皮肤工坊：皮肤组件合并与原子写入。
pub mod skin_workshop;
// 训练谱面生成。
pub mod trainer;
// 环境探测与功能可用性评估。
pub mod collections;
pub mod danser;
pub mod encoders;
pub mod environment;
pub mod game_session;
pub mod music_player;
pub mod tournament_pools;
