//! opp-core：osu! 工具集 OPP 的无界面核心。

extern crate self as opp_core;

pub mod error;
pub mod events;
pub mod hooks;
pub mod infrastructure;
pub mod ops;
pub mod rpc;
pub mod runtime;

mod core;

#[cfg(test)]
mod op_macro_tests;

pub use core::Core;
pub use error::{CommandError, CommandResult};
pub use events::{emit, emit_to};
pub use opp_core_macros::{op, register_ops};
