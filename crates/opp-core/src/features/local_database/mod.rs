//! 用户自建本地数据库：负责首次初始化、位置配置持久化与失败后的重试/重新定位。
//! SQLite 的实际读写由 `infrastructure/local_database` 提供，本模块只做状态编排。
pub mod config;
pub mod models;
pub mod service;

pub use service::{LocalDatabaseService, Runtime as DatabaseSession};

use crate::{CommandResult, Core};
use models::{DatabasePhase, LocalDatabaseStatus};

/// 供桌面与 HTTP 共用。配置提交成功后，迁移失败单独报告，不撤销有效配置。
fn configure(
    core: &Core,
    operation: impl FnOnce(&LocalDatabaseService) -> CommandResult<LocalDatabaseStatus>,
) -> CommandResult<LocalDatabaseStatus> {
    core.ensure_active()?;
    let status = operation(&core.local_database)?;
    // 配置操作已释放数据库写锁。迁移按与扫描相同的顺序获取持久化锁及数据库会话。
    if status.phase == DatabasePhase::Ready {
        let span = crate::infrastructure::logging::global()
            .map(|log| log.operation("local_database", "migrate_cached_indexes"));
        let _ = crate::infrastructure::logging::finish_span(
            span,
            core.local_analysis.migrate_cached_indexes(),
        );
    }
    core.local_database.status()
}

pub fn initialize(core: &Core, directory: &str) -> CommandResult<LocalDatabaseStatus> {
    configure(core, |database| database.initialize(directory))
}

pub fn retry(core: &Core) -> CommandResult<LocalDatabaseStatus> {
    configure(core, LocalDatabaseService::retry)
}

pub fn locate(core: &Core, directory: &str) -> CommandResult<LocalDatabaseStatus> {
    configure(core, |database| database.locate(directory))
}
