//! 游戏会话的数据契约：启动目标、曲包打开结果、媒体条目与回放指纹。

use std::{collections::HashMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::features::local_analysis::LocalClient;

/// 启动目标：Windows 需以安装目录作为工作目录；Linux 直接执行命令名。
#[derive(Debug, Clone)]
pub struct LaunchTarget {
    pub exe: PathBuf,
    pub working_dir: Option<PathBuf>,
}

/// 批量打开曲包的结果统计与失败原因列表。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatmapOpenResult {
    pub opened: usize,
    pub failed: usize,
    pub failures: Vec<String>,
}

/// 媒体库条目：`kind` 为 `replay` 或 `screenshot`，`modified_at` 为 RFC3339。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameMediaItem {
    pub client: LocalClient,
    pub path: String,
    pub kind: String,
    pub modified_at: Option<String>,
    pub size: u64,
}

/// 回放文件指纹：仅取自文件系统元数据，不读取文件内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayFingerprint {
    pub path: String,
    pub size: u64,
    pub modified_at_millis: u128,
}

/// 一次回放差分的基线：媒体目录内全部 `.osr` 的指纹表，键为小写规范化路径。
pub type ReplaySnapshot = HashMap<String, ReplayFingerprint>;
