//! 环境探测：按需收集当前功能判定真正需要的 [`Facts`]（避免多余 I/O），
//! 再交给 [`evaluate`](super::evaluate) 纯函数判定可用性。本模块不做任何
//! 写操作：可写性只做只读元数据检查，不落盘临时探测文件。

use std::path::{Path, PathBuf};

use crate::error::CommandResult;
use crate::features::local_analysis::sources::ResolvedSource;
use crate::infrastructure::platform::{find_in_path, game_process_state};

use super::*;

/// 探测当前环境并评估 `feature` 对 `client` 的可用性。
///
/// 只探测该功能判定真正需要的事实：客户端不匹配或功能未迁移时直接由
/// `evaluate` 给出 `Unsupported`，不触发文件系统与进程探测。`Err` 仅来自
/// 本地数据源解析失败；环境不满足时以状态（而非错误）表达。
pub fn feature_availability(
    core: &crate::Core,
    client: LocalClient,
    feature: FeatureId,
) -> CommandResult<FeatureAvailability> {
    let mut facts = Facts {
        windows: cfg!(windows),
        client,
        launchable: false,
        readable: false,
        writable: false,
        ffmpeg: false,
        danser: false,
        process: ProcessState::Stopped,
    };
    match feature {
        FeatureId::GameLaunch => facts.launchable = is_launchable(core, client)?,
        FeatureId::BeatmapImport => match client {
            // stable 直接写安装目录内的谱面目录；lazer 经由客户端导入。
            LocalClient::Stable => facts.writable = is_writable(core, client)?,
            LocalClient::Lazer => facts.launchable = is_launchable(core, client)?,
        },
        FeatureId::LocalRead => facts.readable = is_readable(core, client)?,
        // 收藏写回尚未迁移到核心库；文件关联与显示伽马只取决于平台。
        FeatureId::CollectionWrite | FeatureId::FileAssociation | FeatureId::DisplayGamma => {}
        FeatureId::LazerDedupe => {
            if client == LocalClient::Lazer {
                facts.writable = is_writable(core, client)?;
                facts.process = client_process(client);
            }
        }
        FeatureId::StableVideoFix => {
            if client == LocalClient::Stable {
                let settings = core.store.settings_snapshot()?;
                facts.ffmpeg = external_tool(settings.ffmpeg_executable_path.as_deref(), "ffmpeg");
                facts.writable = is_writable(core, client)?;
                facts.process = client_process(client);
            }
        }
        FeatureId::DanserRender => {
            let settings = core.store.settings_snapshot()?;
            facts.danser = external_tool(settings.danser_executable_path.as_deref(), "danser");
        }
    }
    Ok(evaluate(feature, &facts))
}

/// 解析客户端数据源（含用户手动覆盖路径）。
fn resolved_source(core: &crate::Core, client: LocalClient) -> CommandResult<ResolvedSource> {
    core.local_analysis.resolved_source(client)
}

/// 读 / 写检查针对的数据目录：stable 为谱面目录，lazer 为 `files/` 仓库。
fn io_root(source: &ResolvedSource, client: LocalClient) -> Option<&Path> {
    match client {
        LocalClient::Stable => source.beatmap_root.as_deref(),
        LocalClient::Lazer => source.repository_root.as_deref(),
    }
}

fn is_readable(core: &crate::Core, client: LocalClient) -> CommandResult<bool> {
    let source = resolved_source(core, client)?;
    Ok(io_root(&source, client).is_some_and(|root| std::fs::read_dir(root).is_ok()))
}

/// 无副作用的可写探测：不落盘临时文件，以目录存在且未标记只读为准。
fn is_writable(core: &crate::Core, client: LocalClient) -> CommandResult<bool> {
    let source = resolved_source(core, client)?;
    Ok(io_root(&source, client).is_some_and(|root| {
        std::fs::metadata(root)
            .map(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
            .unwrap_or(false)
    }))
}

/// 能否启动客户端：统一交给 `game_session::resolve_client_install`，与实际
/// 启动/识别共用同一套安装解析（数据根、平台候选与注册表卸载项回退一致）。
fn is_launchable(core: &crate::Core, client: LocalClient) -> CommandResult<bool> {
    Ok(crate::features::game_session::resolve_client_install(core, client).is_some())
}

/// 外部组件探测：设置中配置的路径存在即认，否则在 `PATH` 中查找。
fn external_tool(configured: Option<&str>, name: &str) -> bool {
    configured
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .is_some_and(|path| path.is_file())
        || find_in_path(name).is_some()
}

fn client_process(client: LocalClient) -> ProcessState {
    game_process_state(&client.to_string())
}
