//! 面向用户的业务功能模块集合。

// OAuth 登录、凭据存储与账号资料/成绩查询。
pub mod account;
// 应用设置的读取与引导完成标记。
pub mod settings;
// 社区联机房间与赛事查询。
pub mod community;
// 本地库数据库的定位、初始化与迁移状态。
pub mod local_database;
// 公开音乐歌单链接识别及来源适配。
pub mod music_playlists;
// 网易云歌单拉取与曲目解析。
pub mod netease_playlist;
// OpenTabletDriver（OTD）进程与配置管理。
pub mod tablet_driver;
// Osekai 奖章数据查询。
pub mod osekai;
// 聊天翻译：多提供方文本翻译（Google 免费端点/腾讯云/百度/OpenAI 兼容 LLM）。
pub mod translation;
