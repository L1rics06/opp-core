//! 用户自建本地数据库：负责首次初始化、位置配置持久化与失败后的重试/重新定位。
//! SQLite 的实际读写由 `infrastructure/local_database` 提供，本模块只做状态编排。
pub mod config;
pub mod models;
pub mod service;

pub use service::{LocalDatabaseService, Runtime as DatabaseSession};
