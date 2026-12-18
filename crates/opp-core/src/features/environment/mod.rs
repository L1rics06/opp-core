//! 环境能力评估：以 `Facts` 探测事实为输入，用纯函数判定各功能在当前
//! 环境（客户端类型、目录权限、外部依赖、进程状态）下的可用性。
//! 探测与评估分离：本模块只做判定，探测入口在 [`probes`]。

mod probes;
#[cfg(test)]
mod tests;

pub use probes::feature_availability;

use serde::{Deserialize, Serialize};

use crate::error::CommandError;
use crate::features::local_analysis::LocalClient;
use crate::infrastructure::platform::ProcessState;

/// 可用性评估覆盖的功能条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureId {
    GameLaunch,
    BeatmapImport,
    LocalRead,
    CollectionWrite,
    LazerDedupe,
    StableVideoFix,
    DanserRender,
    FileAssociation,
    DisplayGamma,
    TosuStart,
    TosuStop,
    ObsConnect,
}

/// 按序列化契约的蛇形名称解析（如 `"stable_video_fix"`）；解码直接复用
/// serde 的命名规则，未知名称返回 `INVALID_ARGS`。
impl std::str::FromStr for FeatureId {
    type Err = CommandError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::deserialize(serde::de::value::StrDeserializer::<serde_json::Error>::new(
            s,
        ))
        .map_err(|_| CommandError::invalid_args("feature", "必须是支持的功能标识（snake_case）"))
    }
}

/// 功能可用状态；`Checking` 供宿主异步探测期间的占位展示，不会由
/// `evaluate` 产出。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unsupported,
    MissingConfiguration,
    MissingDependency,
    TemporarilyBlocked,
    DetectionFailed,
    Checking,
}

/// 单个功能的可用性判定结果（对宿主 / HTTP 的序列化契约，蛇形字段名）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureAvailability {
    pub feature: FeatureId,
    pub status: Availability,
    pub reason_code: Option<String>,
    pub message: Option<String>,
    pub suggested_action: Option<String>,
}

/// 一次评估所依据的环境探测事实快照；由 [`probes`] 或宿主自行收集。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub windows: bool,
    pub client: LocalClient,
    pub launchable: bool,
    pub readable: bool,
    pub writable: bool,
    pub ffmpeg: bool,
    pub danser: bool,
    pub process: ProcessState,
}

/// 判定 `feature` 在给定环境事实下的可用性；纯函数，不做任何 I/O。
///
/// tosu / OBS 工具域条目（`tosu_start`、`tosu_stop`、`obs_connect`）不依赖
/// 客户端事实，此处一律 `Unsupported`，请改用对应的 `evaluate_tosu_start` /
/// `evaluate_tosu_stop` / `evaluate_obs_connect`。
pub fn evaluate(feature: FeatureId, facts: &Facts) -> FeatureAvailability {
    let status = match feature {
        FeatureId::GameLaunch => configured(facts.launchable),
        FeatureId::BeatmapImport => match facts.client {
            LocalClient::Stable => configured(facts.writable),
            LocalClient::Lazer => configured(facts.launchable),
        },
        FeatureId::LocalRead => configured(facts.readable),
        // 收藏写回仅支持 stable（lazer 收藏夹只读）：写回的临时文件与 .db.bak
        // 备份落在 collection.db 同目录，目录可写即一并满足备份要求；进程须确认
        // 已停止，探测不确定按未停止处理，避免与游戏退出时的回写冲突。
        FeatureId::CollectionWrite => {
            if facts.client != LocalClient::Stable {
                Availability::Unsupported
            } else {
                match facts.process {
                    ProcessState::Running => Availability::TemporarilyBlocked,
                    ProcessState::Unknown => Availability::DetectionFailed,
                    ProcessState::Stopped if facts.writable => Availability::Available,
                    ProcessState::Stopped => Availability::MissingConfiguration,
                }
            }
        }
        FeatureId::LazerDedupe => {
            if facts.client != LocalClient::Lazer {
                Availability::Unsupported
            } else {
                match facts.process {
                    ProcessState::Running => Availability::TemporarilyBlocked,
                    ProcessState::Unknown => Availability::DetectionFailed,
                    ProcessState::Stopped if facts.writable => Availability::Available,
                    ProcessState::Stopped => Availability::MissingConfiguration,
                }
            }
        }
        FeatureId::StableVideoFix => {
            if facts.client != LocalClient::Stable {
                Availability::Unsupported
            } else if !facts.ffmpeg {
                Availability::MissingDependency
            } else if !facts.writable {
                Availability::MissingConfiguration
            } else {
                match facts.process {
                    ProcessState::Running => Availability::TemporarilyBlocked,
                    ProcessState::Unknown => Availability::DetectionFailed,
                    ProcessState::Stopped => Availability::Available,
                }
            }
        }
        // danser 渲染视频依赖 ffmpeg 编码输出，缺一即视为依赖缺失。
        FeatureId::DanserRender => {
            if facts.danser && facts.ffmpeg {
                Availability::Available
            } else {
                Availability::MissingDependency
            }
        }
        // 文件关联与显示伽马属于桌面外壳职责，仅 Windows 宿主可用。
        FeatureId::FileAssociation | FeatureId::DisplayGamma => {
            if facts.windows {
                Availability::Available
            } else {
                Availability::Unsupported
            }
        }
        FeatureId::TosuStart | FeatureId::TosuStop | FeatureId::ObsConnect => {
            Availability::Unsupported
        }
    };
    report(feature, status)
}

fn configured(ok: bool) -> Availability {
    if ok {
        Availability::Available
    } else {
        Availability::MissingConfiguration
    }
}

/// 把状态翻译成带稳定 `reason_code` 与用户可读文案的结果。
fn report(feature: FeatureId, status: Availability) -> FeatureAvailability {
    let (reason_code, message, suggested_action) = match status {
        Availability::Available | Availability::Checking => (None, None, None),
        Availability::Unsupported => {
            let message = if matches!(
                feature,
                FeatureId::TosuStart | FeatureId::TosuStop | FeatureId::ObsConnect
            ) {
                "该功能属于外部工具域，请使用对应的专用能力判定。"
            } else if feature == FeatureId::CollectionWrite {
                "收藏写回仅支持 osu!stable；lazer 收藏夹为只读镜像。"
            } else {
                "该功能与当前客户端不匹配，或尚未迁移到核心库。"
            };
            (Some("unsupported"), Some(message), None)
        }
        Availability::MissingConfiguration => (
            Some("missing_configuration"),
            Some("缺少必要的目录配置或访问权限。"),
            Some("在设置中确认客户端路径并授予目录访问权限。"),
        ),
        Availability::MissingDependency => (
            Some("missing_dependency"),
            Some("缺少必需的外部组件。"),
            Some("安装对应组件或在设置中指定其路径。"),
        ),
        Availability::TemporarilyBlocked => (
            Some("game_running"),
            Some("osu! 正在运行，无法安全写入其文件。"),
            Some("退出 osu! 后重试。"),
        ),
        Availability::DetectionFailed => (
            Some("process_detection_failed"),
            Some("无法确认 osu! 进程状态，为避免写入冲突已跳过。"),
            Some("稍后重试，或手动确认 osu! 已退出。"),
        ),
    };
    FeatureAvailability {
        feature,
        status,
        reason_code: reason_code.map(str::to_owned),
        message: message.map(str::to_owned),
        suggested_action: suggested_action.map(str::to_owned),
    }
}

/// tosu 能力探测事实：安装状态、进程归属与探测可信度，由 [`probes`] 按
/// Core 现有服务状态与平台函数收集，宿主也可自行提供。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TosuFacts {
    /// 已安装：Windows 下配置的 tosu.exe 校验通过，Linux 下存在受信任的系统托管路径。
    pub installed: bool,
    /// 安装位置存在但提权信任链校验失败（Linux root 受控检查），启动被权限阻止。
    pub permission_blocked: bool,
    /// OPP 托管启动的 tosu 子进程在运行。
    pub owned_running: bool,
    /// 存在任意 tosu 进程（含外部启动的实例）。
    pub any_running: bool,
    /// 进程探测本身是否可信；不可信时按 `DetectionFailed` 保守处理。
    pub state_known: bool,
}

/// OBS 能力探测事实：WebSocket 地址有效性与 OBS 进程状态。探测不读取凭据、
/// 不发起连接；密码缺失在真正连接时以 `OBS_PASSWORD_REQUIRED` 引导。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObsFacts {
    /// 已配置且形如 ws:// 或 wss:// 带主机。
    pub url_valid: bool,
    /// OBS 进程在运行。
    pub running: bool,
    /// 进程探测本身是否可信；不可信时按 `DetectionFailed` 保守处理。
    pub state_known: bool,
}

/// 按显式状态与文案组装工具域判定结果；文案与客户端域不同，不经过
/// [`report`] 的按状态映射。
fn tool_report(
    feature: FeatureId,
    status: Availability,
    reason_code: Option<&str>,
    message: Option<&str>,
    suggested_action: Option<&str>,
) -> FeatureAvailability {
    FeatureAvailability {
        feature,
        status,
        reason_code: reason_code.map(str::to_owned),
        message: message.map(str::to_owned),
        suggested_action: suggested_action.map(str::to_owned),
    }
}

/// TosuStart 能力判定：未安装 → `MissingConfiguration`；安装位置不受信任
/// → `TemporarilyBlocked`（权限阻止）；已有实例（含外部启动）→ `Available`
/// 并带 `already_running`（start 将直接连接现有实例而非重复拉起）。
pub fn evaluate_tosu_start(facts: &TosuFacts) -> FeatureAvailability {
    let outcome = if !facts.state_known {
        (
            Availability::DetectionFailed,
            Some("process_detection_failed"),
            Some("无法确认 tosu 进程状态，为避免重复启动已跳过。"),
            Some("稍后重试，或手动确认 tosu 是否已在运行。"),
        )
    } else if facts.permission_blocked {
        (
            Availability::TemporarilyBlocked,
            Some("permission_blocked"),
            Some("tosu 安装位置不受信任，无法安全提权启动。"),
            Some("使用系统包管理器安装 tosu，或自行启动后由 OPP 连接。"),
        )
    } else if !facts.installed {
        (
            Availability::MissingConfiguration,
            Some("missing_configuration"),
            Some("尚未配置可用的 tosu 可执行文件。"),
            Some("在设置中选择官方发行包中的 tosu 可执行文件。"),
        )
    } else if facts.any_running {
        (Availability::Available, Some("already_running"), None, None)
    } else {
        (Availability::Available, None, None, None)
    };
    let (status, reason_code, message, suggested_action) = outcome;
    tool_report(
        FeatureId::TosuStart,
        status,
        reason_code,
        message,
        suggested_action,
    )
}

/// TosuStop 能力判定：只能停止 OPP 自己启动的实例——托管实例在运行 →
/// `Available`；仅检测到外部实例 → `TemporarilyBlocked`（不能假定能停止外部
/// 进程）；没有实例 → `MissingConfiguration`。
pub fn evaluate_tosu_stop(facts: &TosuFacts) -> FeatureAvailability {
    let outcome = if !facts.state_known {
        (
            Availability::DetectionFailed,
            Some("process_detection_failed"),
            Some("无法确认 tosu 进程状态，为避免误停外部实例已跳过。"),
            Some("稍后重试，或手动确认 tosu 是否由 OPP 启动。"),
        )
    } else if facts.owned_running {
        (Availability::Available, None, None, None)
    } else if facts.any_running {
        (
            Availability::TemporarilyBlocked,
            Some("external_instance"),
            Some("检测到外部启动的 tosu，OPP 只能停止自己启动的实例。"),
            Some("请在其启动处停止外部 tosu，或等待其退出。"),
        )
    } else {
        (
            Availability::MissingConfiguration,
            Some("no_managed_instance"),
            Some("当前没有由 OPP 启动的 tosu 实例。"),
            Some("先通过 OPP 启动 tosu，再执行停止。"),
        )
    };
    let (status, reason_code, message, suggested_action) = outcome;
    tool_report(
        FeatureId::TosuStop,
        status,
        reason_code,
        message,
        suggested_action,
    )
}

/// ObsConnect 能力判定：地址未配置或无效 → `MissingConfiguration`；OBS 未运行
/// → `TemporarilyBlocked`；其余 → `Available`。是否需要密码只有在真正握手时
/// 才能确定，此处不读取凭据、不联网。
pub fn evaluate_obs_connect(facts: &ObsFacts) -> FeatureAvailability {
    let outcome = if !facts.state_known {
        (
            Availability::DetectionFailed,
            Some("process_detection_failed"),
            Some("无法确认 OBS 进程状态，已跳过连接能力判定。"),
            Some("稍后重试，或手动确认 OBS 是否已启动。"),
        )
    } else if !facts.url_valid {
        (
            Availability::MissingConfiguration,
            Some("missing_configuration"),
            Some("OBS WebSocket 地址无效或未配置。"),
            Some("在设置中填写 ws:// 或 wss:// 的 OBS WebSocket 地址。"),
        )
    } else if !facts.running {
        (
            Availability::TemporarilyBlocked,
            Some("obs_not_running"),
            Some("OBS 未运行，无法建立 WebSocket 连接。"),
            Some("启动 OBS Studio 并确认启用 obs-websocket 后重试。"),
        )
    } else {
        (Availability::Available, None, None, None)
    };
    let (status, reason_code, message, suggested_action) = outcome;
    tool_report(
        FeatureId::ObsConnect,
        status,
        reason_code,
        message,
        suggested_action,
    )
}
