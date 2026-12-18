//! 环境探测：按需收集当前功能判定真正需要的 [`Facts`]（避免多余 I/O），
//! 再交给 [`evaluate`](super::evaluate) 纯函数判定可用性。本模块不做任何
//! 写操作：可写性只做只读元数据检查，不落盘临时探测文件。

use std::path::{Path, PathBuf};

use crate::domain::AppSettings;
use crate::error::CommandResult;
use crate::features::local_analysis::sources::ResolvedSource;
use crate::infrastructure::platform::{
    find_in_path, game_process_state, named_process_state, tosu_process_state,
};

use super::*;

/// 探测当前环境并评估 `feature` 对 `client` 的可用性。
///
/// 只探测该功能判定真正需要的事实：客户端不匹配或功能未迁移时直接由
/// `evaluate` 给出 `Unsupported`，不触发文件系统与进程探测。tosu / OBS 工具域
/// 条目不依赖客户端，由 [`tool_availability`] 提前处理。`Err` 仅来自本地数据
/// 源解析失败；环境不满足时以状态（而非错误）表达。
pub fn feature_availability(
    core: &crate::Core,
    client: LocalClient,
    feature: FeatureId,
) -> CommandResult<FeatureAvailability> {
    if let Some(report) = tool_availability(core, feature)? {
        return Ok(report);
    }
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
        FeatureId::CollectionWrite => {
            // 写回目标是 stable 安装根目录下的 collection.db；lazer 只读，不探测。
            if client == LocalClient::Stable {
                facts.writable = collection_db_writable(core)?;
                facts.process = client_process(client);
            }
        }
        // 文件关联与显示伽马只取决于平台；工具域条目已在 tool_availability 中返回。
        FeatureId::FileAssociation
        | FeatureId::DisplayGamma
        | FeatureId::TosuStart
        | FeatureId::TosuStop
        | FeatureId::ObsConnect => {}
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
            // 与 danser 渲染入口同口径：可执行文件沿用其路径发现规则，FFmpeg
            // 依次检查设置路径、PATH 与发行包自带目录；只做文件系统检查，不执行进程。
            facts.danser = crate::features::danser::resolve_danser_path(
                settings.danser_executable_path.as_deref(),
            )
            .is_some();
            facts.ffmpeg = crate::features::danser::resolve_ffmpeg_path(
                settings.ffmpeg_executable_path.as_deref(),
                settings.danser_executable_path.as_deref(),
            )
            .is_some();
        }
    }
    Ok(evaluate(feature, &facts))
}

/// 工具域（tosu / OBS）能力判定：只读取设置快照、tosu 运行时归属与平台进程
/// 探测，不启动进程、不联网、不读取凭据、不改变任何状态。返回 `None` 表示
/// `feature` 属于客户端域，继续走 [`Facts`] 探测。
fn tool_availability(
    core: &crate::Core,
    feature: FeatureId,
) -> CommandResult<Option<FeatureAvailability>> {
    let settings = core.store.settings_snapshot()?;
    let report = match feature {
        FeatureId::TosuStart => Some(evaluate_tosu_start(&tosu_facts(core, &settings))),
        FeatureId::TosuStop => Some(evaluate_tosu_stop(&tosu_facts(core, &settings))),
        FeatureId::ObsConnect => Some(evaluate_obs_connect(&obs_facts(&settings))),
        _ => None,
    };
    Ok(report)
}

/// 收集 tosu 能力事实：安装口径与 tosu 状态页一致（Windows 校验配置路径，
/// Linux 检查系统托管路径及其提权信任链），归属来自 tosu 运行时与平台三态
/// 探测：tasklist / `/proc` 探测失效时 `state_known` 如实为假，由纯函数给出
/// `DetectionFailed`，不冒充「未运行」。托管归属（`owned_running`）来自自身
/// 子进程句柄，`stop` 只会终止该句柄，不受平台探测精度影响。
fn tosu_facts(core: &crate::Core, settings: &AppSettings) -> TosuFacts {
    let (installed, permission_blocked) = tosu_installation(settings);
    let state = tosu_process_state();
    TosuFacts {
        installed,
        permission_blocked,
        owned_running: crate::features::tosu::service::is_owned_running(&core.tosu),
        any_running: state == ProcessState::Running,
        state_known: state != ProcessState::Unknown,
    }
}

/// 安装状态与权限阻止标记；二者互斥（受信任即视为已安装）。
#[cfg(windows)]
fn tosu_installation(settings: &AppSettings) -> (bool, bool) {
    let installed = settings
        .tosu_executable_path
        .as_deref()
        .is_some_and(|path| {
            crate::features::tosu::service::validate_executable(Path::new(path)).is_ok()
        });
    (installed, false)
}

#[cfg(not(windows))]
fn tosu_installation(_settings: &AppSettings) -> (bool, bool) {
    match crate::features::tosu::service::managed_tosu_path() {
        Ok(_) => (true, false),
        // 路径存在但提权信任链校验失败是权限问题，区别于未安装。
        Err(error) => (false, error.code == "TOSU_ELEVATION_ENV_INVALID"),
    }
}

/// 收集 OBS 能力事实：地址按保存时的校验口径做纯解析检查，进程按平台三态
/// 探测（探测失效时 `running` 为假且 `state_known` 如实为假，不冒充「未运行」）。
fn obs_facts(settings: &AppSettings) -> ObsFacts {
    let state = obs_process_state();
    ObsFacts {
        url_valid: obs_url_configured(&settings.obs_websocket_url),
        running: state == ProcessState::Running,
        state_known: state != ProcessState::Unknown,
    }
}

/// 与 `obs::valid_url` 同口径的纯检查：仅接受带主机的 ws:// 或 wss:// 地址。
fn obs_url_configured(value: &str) -> bool {
    url::Url::parse(value.trim())
        .is_ok_and(|parsed| matches!(parsed.scheme(), "ws" | "wss") && parsed.host_str().is_some())
}

/// OBS 进程三态：Windows 存在两个镜像名（obs64.exe 主程序与旧版 obs.exe），
/// 任一在运行即 Running；确认都不在运行才 Stopped；任一探测失败即 Unknown。
#[cfg(windows)]
fn obs_process_state() -> ProcessState {
    merge_process_states(&[
        named_process_state("obs64.exe", "obs"),
        named_process_state("obs.exe", "obs"),
    ])
}

#[cfg(not(windows))]
fn obs_process_state() -> ProcessState {
    named_process_state("obs64.exe", "obs")
}

/// 聚合多次进程探测：任一 `Running` 即 `Running`；全部确认 `Stopped` 才
/// `Stopped`；存在探测失效时按「可能在运行」保守为 `Unknown`。
#[cfg(any(windows, test))]
fn merge_process_states(states: &[ProcessState]) -> ProcessState {
    if states.contains(&ProcessState::Running) {
        ProcessState::Running
    } else if states.contains(&ProcessState::Unknown) {
        ProcessState::Unknown
    } else {
        ProcessState::Stopped
    }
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

/// collection.db 写回目录的可写探测：与 `collections::stable` 的 `stable_path`
/// 同口径取 stable 安装根目录——写回的临时文件、`.db.bak` 备份与失败回滚都
/// 落在该目录，目录可写即一并满足备份要求。沿用只读元数据检查，不落盘探测文件。
fn collection_db_writable(core: &crate::Core) -> CommandResult<bool> {
    let source = core.local_analysis.source_status(LocalClient::Stable)?;
    Ok(source.install_root.as_deref().is_some_and(|root| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obs_url_requires_ws_scheme_and_host() {
        assert!(obs_url_configured("ws://127.0.0.1:4455"));
        assert!(obs_url_configured(" wss://obs.example.com "));
        // 非 ws(s) 协议、无主机与非法文本都不视为已配置。
        assert!(!obs_url_configured("http://127.0.0.1:4455"));
        assert!(!obs_url_configured("ws://"));
        assert!(!obs_url_configured(""));
        assert!(!obs_url_configured("不是地址"));
    }

    #[test]
    fn process_state_merge_prefers_running_then_unknown_over_stopped() {
        assert_eq!(
            merge_process_states(&[ProcessState::Stopped, ProcessState::Stopped]),
            ProcessState::Stopped
        );
        assert_eq!(
            merge_process_states(&[ProcessState::Running, ProcessState::Stopped]),
            ProcessState::Running
        );
        // 任一探测失效都不得断言 Stopped。
        assert_eq!(
            merge_process_states(&[ProcessState::Stopped, ProcessState::Unknown]),
            ProcessState::Unknown
        );
    }
}
