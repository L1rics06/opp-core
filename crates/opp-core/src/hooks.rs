//! 宿主钩子：core 向宿主环境的少量反向调用。

use std::sync::{Arc, OnceLock};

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

struct NoHooks;

impl HostHooks for NoHooks {}

static INSTALLED: OnceLock<Arc<dyn HostHooks>> = OnceLock::new();
static DEFAULT: OnceLock<Arc<dyn HostHooks>> = OnceLock::new();

/// 安装宿主钩子。首次生效，之后的调用只记 warn 日志。
pub fn install(hooks: Arc<dyn HostHooks>) {
    if INSTALLED.set(hooks).is_err() {
        crate::log_warn!("hooks", "宿主钩子已安装，忽略重复安装");
    }
}

/// 获取已安装的宿主钩子；未安装时返回空实现。
pub fn get() -> &'static Arc<dyn HostHooks> {
    if let Some(hooks) = INSTALLED.get() {
        return hooks;
    }
    DEFAULT.get_or_init(|| Arc::new(NoHooks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingHooks {
        statuses: Mutex<Vec<bool>>,
        restores: Mutex<usize>,
    }

    impl HostHooks for RecordingHooks {
        fn on_game_status(&self, running: bool) {
            self.statuses.lock().expect("锁未中毒").push(running);
        }

        fn restore_main_window(&self) {
            *self.restores.lock().expect("锁未中毒") += 1;
        }

        fn any_window_visible(&self) -> bool {
            false
        }
    }

    struct SecondHooks;

    impl HostHooks for SecondHooks {}

    #[test]
    fn install_replaces_default_hooks() {
        assert!(get().any_window_visible());

        let recording = Arc::new(RecordingHooks {
            statuses: Mutex::new(Vec::new()),
            restores: Mutex::new(0),
        });
        install(recording.clone());
        assert!(!get().any_window_visible());
        get().on_game_status(true);
        get().restore_main_window();
        assert_eq!(*recording.statuses.lock().expect("锁未中毒"), vec![true]);
        assert_eq!(*recording.restores.lock().expect("锁未中毒"), 1);

        install(Arc::new(SecondHooks));
        assert!(!get().any_window_visible());
    }
}
