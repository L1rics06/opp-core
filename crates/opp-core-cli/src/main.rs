//! opp-core 命令行入口：启动本地 HTTP API 或打印平台能力。

mod lock;
mod serve;
mod token;

use std::path::PathBuf;
use std::process::ExitCode;

/// 解析出的子命令。
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve {
        data_dir: Option<PathBuf>,
        listen: Option<String>,
        token_file: Option<PathBuf>,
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
        other => Err(format!("未知命令：{other}")),
    }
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
    fn rejects_bad_arguments() {
        assert!(parse(&args(&["serve", "--data-dir"])).is_err());
        assert!(parse(&args(&["serve", "--listen"])).is_err());
        assert!(parse(&args(&["serve", "--unknown", "value"])).is_err());
        assert!(parse(&args(&["serve", "positional"])).is_err());
        assert!(parse(&args(&["nope"])).is_err());
        assert!(parse(&args(&["capabilities", "extra"])).is_err());
    }
}
