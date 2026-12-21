//! 设置读写的服务函数。

use crate::Core;
use crate::domain::AppSettings;
use crate::error::{CommandError, CommandResult};

/// 读取应用设置；下载目录未设置时自动补平台默认值并持久化。
pub async fn get(core: &Core) -> CommandResult<AppSettings> {
    let store = std::sync::Arc::clone(&core.store);
    crate::infrastructure::tasks::blocking_io("get_settings", move || {
        let mut settings = store.settings_snapshot()?;
        if settings.beatmap_download_directory.is_none() {
            settings = store.update_settings(|settings| {
                if settings.beatmap_download_directory.is_none() {
                    settings.beatmap_download_directory = default_download_directory();
                }
                settings.clone()
            })?;
        }
        Ok(settings)
    })
    .await?
}

/// 上报全局引导已完成版本，只升不降。
pub async fn mark_onboarding_seen(core: &Core, version: u32) -> CommandResult<AppSettings> {
    let store = std::sync::Arc::clone(&core.store);
    crate::infrastructure::tasks::blocking_io("mark_onboarding_seen", move || {
        store.update_settings(|settings| {
            settings.onboarding_version = settings.onboarding_version.max(version);
            settings.clone()
        })
    })
    .await?
}

/// 上报单页引导版本；`page_id` 限 ASCII 字母数字与 `-_`，版本只升不降。
pub async fn mark_page_onboarding_seen(
    core: &Core,
    page_id: String,
    version: u32,
) -> CommandResult<AppSettings> {
    let store = std::sync::Arc::clone(&core.store);
    crate::infrastructure::tasks::blocking_io("mark_page_onboarding_seen", move || {
        if page_id.is_empty()
            || page_id.len() > 64
            || !page_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(CommandError::new("INVALID_PAGE_ID", "页面引导标识无效"));
        }
        store.update_settings(|settings| {
            let stored = settings
                .page_onboarding_versions
                .entry(page_id)
                .or_default();
            *stored = (*stored).max(version);
            settings.clone()
        })
    })
    .await?
}

/// 持久化新设置：钳制缓存上限、补默认下载目录，并广播动效偏好的变化。
pub async fn update(core: &Core, mut settings: AppSettings) -> CommandResult<AppSettings> {
    let local_analysis = std::sync::Arc::clone(&core.local_analysis);
    let store = std::sync::Arc::clone(&core.store);
    crate::infrastructure::tasks::blocking_io(
        "update_settings",
        move || -> CommandResult<AppSettings> {
            settings.cache_limit_mb = settings.cache_limit_mb.clamp(64, 10_240);
            if settings.beatmap_download_directory.is_none() {
                settings.beatmap_download_directory = default_download_directory();
            }
            local_analysis.set_thumbnail_cache_limit_mb(settings.cache_limit_mb)?;
            let motion_changed = store.update_settings(|stored| {
                let changed = stored.reduce_motion != settings.reduce_motion;
                *stored = settings.clone();
                changed
            })?;
            if motion_changed {
                crate::emit("motion-preference-changed", &settings.reduce_motion);
            }
            Ok(settings)
        },
    )
    .await?
}

fn default_download_directory() -> Option<String> {
    crate::infrastructure::platform::default_download_dir().map(|path| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use crate::Core;
    use crate::domain::AppSettings;

    use super::{get, mark_onboarding_seen, mark_page_onboarding_seen, update};

    fn settings_json(settings: &AppSettings) -> serde_json::Value {
        serde_json::to_value(settings).expect("设置可序列化")
    }

    #[tokio::test]
    async fn get_settings_fills_default_download_directory_and_persists() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let core = Core::new(dir.path()).expect("装配核心");
        let first = get(&core).await.expect("首次读取设置");
        assert!(first.beatmap_download_directory.is_some());
        drop(core);
        let second = get(&Core::new(dir.path()).expect("重新装配核心"))
            .await
            .expect("再次读取设置");
        assert_eq!(settings_json(&first), settings_json(&second));
    }

    #[tokio::test]
    async fn mark_onboarding_seen_only_raises_version() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let core = Core::new(dir.path()).expect("装配核心");
        let after_high = mark_onboarding_seen(&core, 3)
            .await
            .expect("标记引导版本 3");
        assert_eq!(settings_json(&after_high)["onboarding_version"], 3);
        let after_low = mark_onboarding_seen(&core, 1)
            .await
            .expect("标记引导版本 1");
        assert_eq!(settings_json(&after_low)["onboarding_version"], 3);
    }

    #[tokio::test]
    async fn mark_page_onboarding_seen_rejects_invalid_page_id() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let core = Core::new(dir.path()).expect("装配核心");
        let error = mark_page_onboarding_seen(&core, "bad id".to_string(), 1)
            .await
            .expect_err("含空格的页面标识应被拒绝");
        assert_eq!(error.code, "INVALID_PAGE_ID");
        assert_ne!(error.code, "INVALID_ARGS");
        let ok = mark_page_onboarding_seen(&core, "tour_1".to_string(), 2)
            .await
            .expect("合法页面标识应成功");
        assert_eq!(settings_json(&ok)["page_onboarding_versions"]["tour_1"], 2);
    }

    #[tokio::test]
    async fn update_clamps_cache_limit_mb_into_range() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let core = Core::new(dir.path()).expect("装配核心");
        let too_large = update(
            &core,
            serde_json::from_str::<AppSettings>("{\"cache_limit_mb\":999999}").expect("设置"),
        )
        .await
        .expect("保存过大的缓存上限");
        assert_eq!(too_large.cache_limit_mb, 10_240);
        let too_small = update(
            &core,
            serde_json::from_str::<AppSettings>("{\"cache_limit_mb\":1}").expect("设置"),
        )
        .await
        .expect("保存过小的缓存上限");
        assert_eq!(too_small.cache_limit_mb, 64);
    }
}
