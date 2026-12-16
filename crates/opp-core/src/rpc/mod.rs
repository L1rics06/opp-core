//! 命令注册表与本地服务。
mod registry;

#[cfg(feature = "server")]
pub mod server;

pub use registry::{
    ArgMeta, Args, OpFuture, OpMeta, OpRegistry, OpResult, encode_result, encode_value,
    op_task_failed,
};
