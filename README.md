# opp-core

osu! 工具集 [OPP](https://github.com/osuplusplus/OPP) 的无界面核心：纯 Rust 库 + 可选的本地 HTTP 接口，不依赖任何 UI 框架（也不依赖 Tauri）。

## 当前状态

正在从 OPP 抽取：目前包含基础设施（错误契约、日志、事件总线、全局执行器、宿主钩子、本地数据库、存储、网络与平台适配）、设置读写服务，以及可选的本地 HTTP 接口（`server` feature，尚无鉴权，暂不可对外使用）；功能模块分批迁入。架构与接口约定见 `docs/architecture.md`。

## 使用方式

- **Rust 宿主**（如 OPP 桌面端、GPUI 应用）：把本库作为依赖，直接调用各 feature 的服务函数。
- **其他语言的客户端**（Flutter、Electron、浏览器、纯后端部署）：启用 `server` feature 后，通过 HTTP 接口和 WebSocket 事件使用。

## 开发命令

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## 目录结构

- `crates/opp-core` — 核心库：`domain/`、`features/`、`infrastructure/`、`core.rs`，以及可选的 `server/`（HTTP 接口与 WebSocket 事件）。
- `docs/architecture.md` — 分层、服务函数约定与 HTTP 接口约定。

## 许可证

MIT，见 `LICENSE`。
