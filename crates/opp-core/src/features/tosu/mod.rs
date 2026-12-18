//! tosu 外部进程发现、启动、停止与状态读取。

pub mod models;
pub mod operations;
pub mod service;

pub use crate::features::obs::start_managed_tosu;
pub use operations::*;
pub use service::{TosuRuntime, cleanup_on_exit, live_snapshot, process_running};
