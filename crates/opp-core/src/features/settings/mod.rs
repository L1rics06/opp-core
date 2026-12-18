//! 应用设置：读取与引导完成标记。

mod service;

pub use service::{get, mark_onboarding_seen, mark_page_onboarding_seen, update};
