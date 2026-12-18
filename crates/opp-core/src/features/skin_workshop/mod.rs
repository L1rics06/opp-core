//! 皮肤资源浏览、组件预览、配置合并与安全写入。

// skin.ini 解析与保持原编码、换行风格的结构化回写。
pub mod config;
// 与前端共享的序列化契约：动作、写入模式与结果。
pub mod models;
// 供宿主命令层与 HTTP 接口共用的操作入口：把同步服务方法卸载到对应线程池。
pub mod operations;
// 业务编排：OSK 导入、组件替换、预设迁移与原子发布。
pub mod service;
// 资产扫描与按“连字符分组 / @2x / 帧号”规则构建目录树。
pub mod tree;

pub use operations::*;
pub use service::SkinWorkshopService;
