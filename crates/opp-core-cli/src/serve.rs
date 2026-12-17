//! `serve` 子命令：锁定数据目录、准备令牌并启动本地 HTTP API。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use opp_core::Core;
use opp_core::server::Server;

use crate::lock::DataDirLock;
use crate::token;

const LISTEN_ERROR: &str = "只允许监听本机回环地址";

/// serve 子命令的配置。
pub struct ServeOptions {
    /// 数据目录；缺省时按平台选择默认目录。
    pub data_dir: Option<PathBuf>,
    /// 监听地址；缺省 `127.0.0.1:0`。
    pub listen: Option<String>,
    /// 访问令牌文件；缺省 `<数据目录>/core.token`。
    pub token_file: Option<PathBuf>,
}

/// 安装运行时并阻塞执行 [`serve`]；错误由 main 以退出码 1 打印。
pub fn run(options: ServeOptions) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("opp-core-cli")
        .build()
        .map_err(|error| format!("无法创建 tokio 运行时：{error}"))?;
    opp_core::runtime::install(runtime.handle().clone());
    let result = runtime.block_on(serve(options));
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    result
}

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

async fn serve(options: ServeOptions) -> Result<(), String> {
    let data_dir = options.data_dir.unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)
        .map_err(|error| format!("无法创建数据目录 {}：{error}", data_dir.display()))?;

    let _logger = opp_core::infrastructure::logging::init(&data_dir);

    let _lock =
        DataDirLock::acquire(&data_dir).map_err(|error| format!("无法锁定数据目录：{error}"))?;

    let core =
        Arc::new(Core::new(&data_dir).map_err(|error| format!("初始化核心服务失败：{error}"))?);

    let token_path = options
        .token_file
        .unwrap_or_else(|| data_dir.join("core.token"));
    let token = token::load_or_create(&token_path)
        .map_err(|error| format!("无法读取或生成访问令牌 {}：{error}", token_path.display()))?;

    let listen = options.listen.unwrap_or_else(|| "127.0.0.1:0".to_string());
    let addr: SocketAddr = listen.parse().map_err(|_| LISTEN_ERROR)?;
    if !addr.ip().is_loopback() {
        return Err(LISTEN_ERROR.to_string());
    }

    let bound = Server::with_token(core, Arc::from(token.as_str()))
        .bind(addr)
        .await
        .map_err(|error| format!("无法绑定监听地址 {addr}：{error}"))?;
    let local_addr = bound.local_addr();

    let port_path = data_dir.join("core.port");
    std::fs::write(&port_path, format!("{}\n", local_addr.port()))
        .map_err(|error| format!("无法写入端口文件 {}：{error}", port_path.display()))?;

    println!("opp-core 正在监听 http://{local_addr}");
    println!("访问令牌文件：{}", token_path.display());

    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let result = bound.serve(shutdown).await;
    let _ = std::fs::remove_file(&port_path);
    opp_core::infrastructure::logging::shutdown();
    result.map_err(|error| format!("服务异常退出：{error}"))
}
