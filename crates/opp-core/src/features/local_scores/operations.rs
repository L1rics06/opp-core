//! 本地成绩的操作入口：在阻塞 IO 线程执行只读刷新。
use crate::error::CommandResult;

use super::ScoreStatus;

/// 刷新本地成绩库；在阻塞 IO 线程执行，并用登录用户名挑选默认玩家。
pub async fn refresh_local_scores(
    core: &std::sync::Arc<crate::Core>,
    force: bool,
) -> CommandResult<ScoreStatus> {
    let core = std::sync::Arc::clone(core);
    crate::infrastructure::tasks::blocking_io("refresh_local_scores", move || {
        core.local_scores.refresh(
            &core.local_analysis,
            force,
            core.store.read(|s| s.username.clone())?,
        )
    })
    .await?
}
