# opp-core

[![CI](https://github.com/L1rics06/opp-core/actions/workflows/ci.yml/badge.svg)](https://github.com/L1rics06/opp-core/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Headless core of the osu! toolkit OPP: a pure Rust library with an optional local HTTP API.

opp-core 是从 [OPP](https://github.com/osuplusplus/OPP) 抽取的 osu! 工具库。它能独立运行，提供 Rust 接口、命令行工具和可选的本机 HTTP 服务，不依赖 OPP 或 Tauri。项目由社区维护，与 osu! 官方无隶属关系。

[阅读 Wiki](https://l1rics06.github.io/opp-core/) · [桌面谱库接入](docs/desktop-library.md) · [架构与接口](docs/architecture.md) · [Playground 实现目标](docs/playground.md)

## 为什么叫它「游乐场」

我们希望同一套 osu! 能力能让大家自由试验新技术栈，也能让不会编程的玩家参与创造。比如，你只想在今晚直播时，连续重开十次就收到一次换图提醒。能否用一句话让 Agent 写出这条规则，用几段游玩记录试一试，下播后再把它干净地撤掉？

这是 [OPP Playground](docs/playground.md) 的第一个实验设想。我们计划先验证插件的动态组合、事件回放和安全卸载，再探索用稳定的接口契约逐步替代客户端对特定 Tauri 命令的依赖。插件运行时尚未实现。

欢迎用 GPUI、Flutter、Electron 或自己喜欢的技术栈试做客户端。可以先从一个小功能开始，例如列出本地谱面，或在启动游戏前检查目标客户端是否可用。遇到接口缺口，欢迎[提出建议](https://github.com/L1rics06/opp-core/issues/new/choose)或提交 PR。

## 可以用它做什么

- 探测 Windows 和 Linux 上的 Stable 与 lazer，区分安装目录、数据目录和运行状态。
- 查询本地谱库、成绩和相似谱面，搜索并下载在线谱面，读取收藏和备份 Stable 数据。
- 在 Rust 宿主中管理 Danser 渲染队列、探测 FFmpeg 编码器、构建音乐队列并解析比赛图池。

各模块的 Rust 和 HTTP 覆盖范围见[迁移进度](docs/migration-progress.md)，不同环境的可用条件见[兼容矩阵](docs/compatibility-matrix.md)。

## 快速开始

安装稳定版 Rust。Ubuntu 上还需要安装 `libdbus-1-dev` 和 `pkg-config`。

```bash
git clone https://github.com/L1rics06/opp-core
cd opp-core
cargo run -p opp-core-cli -- capabilities
cargo run -p opp-core-cli -- feature-availability --client lazer --feature game_launch
```

第二条查询会返回 JSON，说明当前机器能否启动 lazer。查询本身不会启动游戏。

### 启动本地 HTTP 服务

```bash
cargo run -p opp-core-cli -- serve --listen 127.0.0.1:39611
```

在另一个终端执行 `curl http://127.0.0.1:39611/healthz`，正常时会收到 `ok`。省略 `--listen` 时系统自动分配端口，实际端口写入数据目录的 `core.port`。

服务只监听本机回环地址。`/v1` HTTP 请求使用 Bearer 令牌，WebSocket `/v1/events` 在第一帧认证。令牌默认保存在数据目录的 `core.token`。请勿把令牌放入网页源码、日志或问题报告。

### CLI 命令

| 命令 | 说明 |
| --- | --- |
| `opp-core serve [--data-dir <目录>] [--listen <地址>] [--token-file <路径>]` | 启动本地 HTTP API；`--listen` 仅允许回环地址 |
| `opp-core capabilities` | 打印当前平台能力开关（JSON） |
| `opp-core feature-availability --client <stable\|lazer> --feature <标识> [--data-dir <目录>]` | 评估功能在当前环境的可用性（JSON） |
| `opp-core --help` | 打印用法 |

## 使用方式

- **Rust 宿主**（如 OPP 桌面端、GPUI 应用）：把本库作为依赖，直接调用各 feature 的服务函数。
- **其他语言的客户端**（Flutter、Electron、浏览器、纯后端部署）：启用 `server` feature 后，通过已开放的 HTTP 接口和 WebSocket 事件使用。仅提供 Rust 接口的模块见[迁移进度](docs/migration-progress.md)。

## 兼容性

| | Windows | Linux |
| --- | --- | --- |
| CI 平台 | `windows-latest` | `ubuntu-22.04` |
| 额外依赖 | 无 | `libdbus-1-dev`（凭据存储） |
| 默认数据目录 | `%APPDATA%\opp-core` | `$XDG_DATA_HOME/opp-core` 或 `~/.local/share/opp-core` |

## 开发命令

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test -p opp-core   # 必须也能在不启用 server feature 时编译
```

## 目录结构

- `crates/opp-core` — 核心库：`domain/`、`features/`、`infrastructure/`、`core.rs`，以及可选的 `server/`（HTTP 接口与 WebSocket 事件）。
- `crates/opp-core-cli` — `opp-core` 二进制（`serve`、`capabilities` 等）。
- [docs/architecture.md](docs/architecture.md) — 分层、服务函数约定与 HTTP 接口约定。

## 参与贡献

欢迎 issue 与 PR！流程、架构约定与测试要求见 [CONTRIBUTING.md](CONTRIBUTING.md)；Bug 请用 [Bug 模板](.github/ISSUE_TEMPLATE/bug_report.md)，功能建议请用[功能模板](.github/ISSUE_TEMPLATE/feature_request.md)。注意：令牌文件（`core.token`）、密钥与个人数据请勿上传，日志粘贴前先脱敏。

## 许可证

[MIT 许可证](LICENSE) · [来源与版权说明](NOTICE.md)
