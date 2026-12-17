//! OpenTabletDriver（OTD）数位板驱动的检测、托管启停与配置备份。
pub mod adapters;
pub mod models;
pub mod ports;
pub mod service;

pub use models::OtdStatus;
pub use service::{OtdRuntime, backup_to, current_status, set_executable, start_managed};
