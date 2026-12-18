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
pub fn evaluate(feature: FeatureId, facts: &Facts) -> FeatureAvailability {
    let status = match feature {
        FeatureId::GameLaunch => configured(facts.launchable),
        FeatureId::BeatmapImport => match facts.client {
            LocalClient::Stable => configured(facts.writable),
            LocalClient::Lazer => configured(facts.launchable),
        },
        FeatureId::LocalRead => configured(facts.readable),
        // 收藏写回尚未迁移到核心库，无论环境如何都不可用。
        FeatureId::CollectionWrite => Availability::Unsupported,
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
        FeatureId::DanserRender => dependency(facts.danser),
        // 文件关联与显示伽马属于桌面外壳职责，仅 Windows 宿主可用。
        FeatureId::FileAssociation | FeatureId::DisplayGamma => {
            if facts.windows {
                Availability::Available
            } else {
                Availability::Unsupported
            }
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

fn dependency(ok: bool) -> Availability {
    if ok {
        Availability::Available
    } else {
        Availability::MissingDependency
    }
}

/// 把状态翻译成带稳定 `reason_code` 与用户可读文案的结果。
fn report(feature: FeatureId, status: Availability) -> FeatureAvailability {
    let (reason_code, message, suggested_action) = match status {
        Availability::Available | Availability::Checking => (None, None, None),
        Availability::Unsupported => (
            Some("unsupported"),
            Some("该功能与当前客户端不匹配，或尚未迁移到核心库。"),
            None,
        ),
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
