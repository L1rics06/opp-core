//! opp-core 命令行入口：启动本地 HTTP API、打印平台能力或评估功能可用性。

mod availability;
mod lock;
mod serve;
mod token;

use std::path::PathBuf;
use std::process::ExitCode;

use opp_core::features::environment::FeatureId;
use opp_core::features::local_analysis::LocalClient;

/// 解析出的子命令。
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve {
        data_dir: Option<PathBuf>,
        listen: Option<String>,
        token_file: Option<PathBuf>,
    },
    FeatureAvailability {
        data_dir: Option<PathBuf>,
        client: LocalClient,
        feature: FeatureId,
    },
    Capabilities,
    Help,
}

/// 手工解析命令行参数，不合法时返回原因文案。
fn parse(args: &[String]) -> Result<Command, String> {
    let Some((name, rest)) = args.split_first() else {
        return Ok(Command::Help);
    };
    match name.as_str() {
        "--help" | "-h" => Ok(Command::Help),
        "capabilities" => {
            if !rest.is_empty() {
                return Err(format!("capabilities 子命令不接受参数：{}", rest.join(" ")));
            }
            Ok(Command::Capabilities)
        }
        "serve" => parse_serve(rest),
        "feature-availability" => parse_feature_availability(rest),
        other => Err(format!("未知命令：{other}")),
    }
}

/// 解析客户端取值，与 HTTP 接口保持一致的错误文案。
fn parse_client(value: &str) -> Result<LocalClient, String> {
    match value {
        "stable" => Ok(LocalClient::Stable),
        "lazer" => Ok(LocalClient::Lazer),
        _ => Err("参数错误（client）：必须是 stable 或 lazer".to_string()),
    }
}

fn parse_feature_availability(args: &[String]) -> Result<Command, String> {
    let mut data_dir = None;
    let mut client = None;
    let mut feature = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("选项 {flag} 缺少值"))?;
        match flag {
            "--data-dir" => data_dir = Some(PathBuf::from(value)),
            "--client" => client = Some(parse_client(value)?),
            "--feature" => {
                feature = Some(
                    value
                        .parse::<FeatureId>()
                        .map_err(|error| error.to_string())?,
                )
            }
            other if other.starts_with("--") => return Err(format!("未知选项：{other}")),
            other => return Err(format!("无法识别的参数：{other}")),
        }
        index += 2;
    }
    Ok(Command::FeatureAvailability {
        data_dir,
        client: client.ok_or_else(|| "缺少选项 --client".to_string())?,
        feature: feature.ok_or_else(|| "缺少选项 --feature".to_string())?,
    })
}

fn parse_serve(args: &[String]) -> Result<Command, String> {
    let mut data_dir = None;
    let mut listen = None;
    let mut token_file = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("选项 {flag} 缺少值"))?;
        match flag {
            "--data-dir" => data_dir = Some(PathBuf::from(value)),
            "--listen" => listen = Some(value.clone()),
            "--token-file" => token_file = Some(PathBuf::from(value)),
            other if other.starts_with("--") => return Err(format!("未知选项：{other}")),
            other => return Err(format!("无法识别的参数：{other}")),
        }
        index += 2;
    }
    Ok(Command::Serve {
        data_dir,
        listen,
        token_file,
    })
}

fn print_usage() {
    println!("{USAGE}");
}

/// 数据目录缺省值，serve 与 feature-availability 共用。
fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("opp-core")
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                opp_core::infrastructure::platform::home_dir()
                    .map(|home| home.join(".local").join("share"))
            })
            .unwrap_or_else(std::env::temp_dir)
            .join("opp-core")
    }
}

const USAGE: &str = "\
opp-core：osu! 工具集 OPP 的无界面核心，本地 HTTP API 服务。

用法：
  opp-core serve [--data-dir <目录>] [--listen <地址>] [--token-file <路径>]
      启动本地 HTTP API。访问令牌自动生成或复用，实际端口写入
      <数据目录>/core.port，Ctrl+C 优雅退出并删除端口文件。
      --data-dir <目录>    数据目录。默认 Windows 为 %APPDATA%\\opp-core，
                           其他系统为 $XDG_DATA_HOME/opp-core 或 ~/.local/share/opp-core。
      --listen <地址>      监听地址，仅允许本机回环地址，默认 127.0.0.1:0。
      --token-file <路径>  访问令牌文件，默认 <数据目录>/core.token；
                           不存在时自动生成 64 个十六进制字符的令牌。
  opp-core feature-availability --client <stable|lazer> --feature <功能标识>
      [--data-dir <目录>]
      评估指定功能在当前环境对指定客户端的可用性，输出 JSON 后退出。
      --client <客户端>    目标客户端：stable 或 lazer。
      --feature <标识>     功能标识（snake_case），如 game_launch。
      --data-dir <目录>    数据目录，含义与 serve 相同。
  opp-core capabilities
      打印当前平台能力开关的 JSON。
  opp-core --help | -h
      打印本说明。
";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match parse(&arguments) {
        Ok(Command::Help) => {
            print_usage();
            ExitCode::SUCCESS
        }
        Ok(Command::Capabilities) => {
            match serde_json::to_string_pretty(&opp_core::infrastructure::platform::capabilities())
            {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("opp-core：能力序列化失败：{error}");
                    ExitCode::from(1)
                }
            }
        }
        Ok(Command::FeatureAvailability {
            data_dir,
            client,
            feature,
        }) => {
            let options = availability::Options {
                data_dir,
                client,
                feature,
            };
            match availability::run(options) {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("opp-core：{message}");
                    ExitCode::from(1)
                }
            }
        }
        Ok(Command::Serve {
            data_dir,
            listen,
            token_file,
        }) => {
            let options = serve::ServeOptions {
                data_dir,
                listen,
                token_file,
            };
            match serve::run(options) {
                Ok(()) => ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("opp-core：{message}");
                    ExitCode::from(1)
                }
            }
        }
        Err(message) => {
            eprintln!("opp-core：{message}");
            eprintln!("运行 opp-core --help 查看用法。");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, parse};
    use opp_core::features::local_analysis::LocalClient;
    use std::path::PathBuf;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_serve_with_all_options() {
        let command = parse(&args(&[
            "serve",
            "--data-dir",
            "D:/opp-data",
            "--listen",
            "127.0.0.1:8080",
            "--token-file",
            "D:/token.txt",
        ]))
        .unwrap();
        assert_eq!(
            command,
            Command::Serve {
                data_dir: Some(PathBuf::from("D:/opp-data")),
                listen: Some("127.0.0.1:8080".to_string()),
                token_file: Some(PathBuf::from("D:/token.txt")),
            }
        );
    }

    #[test]
    fn parses_bare_commands() {
        assert_eq!(parse(&args(&[])), Ok(Command::Help));
        assert_eq!(parse(&args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["-h"])), Ok(Command::Help));
        assert_eq!(parse(&args(&["capabilities"])), Ok(Command::Capabilities));
        assert_eq!(
            parse(&args(&["serve"])),
            Ok(Command::Serve {
                data_dir: None,
                listen: None,
                token_file: None,
            })
        );
    }

    #[test]
    fn parses_feature_availability_with_all_options() {
        let command = parse(&args(&[
            "feature-availability",
            "--data-dir",
            "D:/opp-data",
            "--client",
            "stable",
            "--feature",
            "game_launch",
        ]))
        .unwrap();
        assert_eq!(
            command,
            Command::FeatureAvailability {
                data_dir: Some(PathBuf::from("D:/opp-data")),
                client: LocalClient::Stable,
                feature: "game_launch".parse().unwrap(),
            }
        );
    }

    #[test]
    fn rejects_bad_feature_availability_arguments() {
        assert!(parse(&args(&["feature-availability"])).is_err());
        assert!(parse(&args(&["feature-availability", "--client", "stable"])).is_err());
        assert!(parse(&args(&["feature-availability", "--feature", "game_launch"])).is_err());
        assert!(parse(&args(&["feature-availability", "--client"])).is_err());
        assert!(parse(&args(&["feature-availability", "--feature"])).is_err());
        assert!(parse(&args(&["feature-availability", "--client", "steam"])).is_err());
        assert!(parse(&args(&["feature-availability", "--feature", "bogus"])).is_err());
        let positional = args(&[
            "feature-availability",
            "--client",
            "stable",
            "--feature",
            "game_launch",
            "positional",
        ]);
        assert!(parse(&positional).is_err());
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse(&args(&["serve", "--data-dir"])).is_err());
        assert!(parse(&args(&["serve", "--listen"])).is_err());
        assert!(parse(&args(&["serve", "--unknown", "value"])).is_err());
        assert!(parse(&args(&["serve", "positional"])).is_err());
        assert!(parse(&args(&["nope"])).is_err());
        assert!(parse(&args(&["capabilities", "extra"])).is_err());
    }
}
