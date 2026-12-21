//! 基础设施：日志等平台无关的跨模块能力。

// trait 内的 async fn 是原文件的既有设计；`pub` 化后 rustc 开始提示
// `async_fn_in_trait`，按原样保留实现，仅在模块声明处关闭该 lint。
#[allow(async_fn_in_trait)]
pub mod community_client;
pub(crate) mod data_dir;
pub mod http;
// 可重建的本地 SQLite 索引：身份识别、连接配置与事务式结构迁移。
pub mod local_database;
pub mod logging;
pub mod osu_api;
pub mod platform;
// 出站 HTTP 代理自动发现（环境变量 / 系统代理 / 本机 7890）。
pub mod proxy;
pub mod storage;
// 有限的重任务线程预算：异步运行时只负责等待，计算在独立线程池执行。
pub mod tasks;

// 可失败、可重试的延迟初始化互斥锁：初始化在首次访问前于调用线程完成。
pub mod lazy_mutex;

pub mod flights;
