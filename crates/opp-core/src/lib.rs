//! opp-core：osu! 工具集 OPP 的无界面核心。

pub mod domain;
pub mod error;
pub mod events;
pub mod features;
pub mod hooks;
pub mod infrastructure;
pub mod runtime;
pub mod tools;

mod core;
mod lifecycle;

#[cfg(feature = "server")]
pub mod server;

pub use core::Core;
pub use error::{CommandError, CommandResult};
pub use events::{emit, emit_to};
