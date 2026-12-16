//! 宿主钩子：core 向宿主环境的少量反向调用。

/// 宿主环境钩子。宿主（如 OPP 桌面壳）提供实现；无宿主时使用空实现。
pub trait HostHooks: Send + Sync + 'static {
    /// 游戏进程启动或退出。
    fn on_game_status(&self, _running: bool) {}
    /// 把主界面窗口恢复到前台（例如从迷你播放器切回）。
    fn restore_main_window(&self) {}
    /// 是否有可见的宿主窗口。无宿主时为 `true`。
    fn any_window_visible(&self) -> bool {
        true
    }
}

/// 安装宿主钩子。首次生效，之后的调用只记 warn 日志。
pub fn install(hooks: std::sync::Arc<dyn HostHooks>) {
    let _ = hooks;
    todo!()
}

/// 获取已安装的宿主钩子；未安装时返回空实现。
pub fn get() -> &'static std::sync::Arc<dyn HostHooks> {
    todo!()
}
