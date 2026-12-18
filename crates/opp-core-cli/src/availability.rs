//! `feature-availability` 子命令：评估指定功能对指定客户端在当前环境的
//! 可用性，输出 JSON 后立即退出。

use std::path::PathBuf;

use opp_core::Core;
use opp_core::features::environment::{self, FeatureId};
use opp_core::features::local_analysis::LocalClient;

/// feature-availability 子命令的配置。
pub struct Options {
    /// 数据目录；缺省时按平台选择默认目录。
    pub data_dir: Option<PathBuf>,
    pub client: LocalClient,
    pub feature: FeatureId,
}

/// 初始化核心服务并评估可用性，返回待打印的 JSON；错误由 main 打印。
pub fn run(options: Options) -> Result<String, String> {
    let data_dir = options.data_dir.unwrap_or_else(crate::default_data_dir);
    std::fs::create_dir_all(&data_dir)
        .map_err(|error| format!("无法创建数据目录 {}：{error}", data_dir.display()))?;
    let core = Core::new(&data_dir).map_err(|error| format!("初始化核心服务失败：{error}"))?;
    let result = environment::feature_availability(&core, options.client, options.feature)
        .map_err(|error| error.to_string())?;
    serde_json::to_string_pretty(&result).map_err(|error| format!("可用性序列化失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::{Options, run};
    use opp_core::features::local_analysis::LocalClient;
    use std::path::PathBuf;

    fn temp_data_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "opp-core-cli-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reports_game_launch_availability_as_json() {
        let dir = temp_data_dir();
        let text = run(Options {
            data_dir: Some(dir.clone()),
            client: LocalClient::Stable,
            feature: "game_launch".parse().unwrap(),
        })
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["feature"], "game_launch");
        assert!(value["status"].is_string());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fails_when_data_dir_is_an_existing_file() {
        let dir = temp_data_dir();
        let file = dir.join("occupied");
        std::fs::write(&file, b"").unwrap();
        let error = run(Options {
            data_dir: Some(file),
            client: LocalClient::Stable,
            feature: "game_launch".parse().unwrap(),
        })
        .unwrap_err();
        assert!(error.contains("无法创建数据目录"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
