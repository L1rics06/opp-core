# 贡献指南

感谢关注 opp-core！无论是最小的问题报告、文档改进，还是用新前端技术栈做的完整客户端实验，都欢迎。

## 开发环境

- Rust 稳定版。
- Linux 需要 `libdbus-1-dev` 和 `pkg-config`（凭据存储依赖）。

## 开发命令

提交前请在本地通过：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test -p opp-core   # 必须也能在不启用 server feature 时编译
```

本地检查只覆盖宿主平台；每个 push 到 `main` 的提交都会在 Windows 与 Linux 双平台运行 CI，阶段以双平台 CI 绿色为完成标准。平台条件代码（`#[cfg(windows)]` 等）两侧都要有对应定义，否则另一侧 clippy 会报 `dead_code`。

## 架构约定

详见 [docs/architecture.md](docs/architecture.md)，要点：

- 业务逻辑只写在 feature 的 service 函数里：普通 Rust 类型进、`CommandResult<T>` 出；需要其他服务时以 `&Core` 传入。
- 薄封装属于调用方：HTTP handler 只解析输入、调用 service、返回结果。
- 仅 `server/` 可以依赖 axum；`features/`、`infrastructure/` 不出现 axum 或 Tauri 类型。
- 一切手写：不引入过程宏、代码生成或命令注册表。
- UI 事件通过 `opp_core::emit` / `emit_to` 发出；后台任务用 `runtime::spawn` / `runtime::spawn_blocking`，不直接 `tokio::spawn`。
- 窗口、托盘、全局热键、剪贴板等系统集成是桌面壳（OPP）的职责，不会进入本仓库；前端实验请通过 HTTP/事件契约对接。

## 提交 PR

1. 从最新 `main` 拉出分支，保持提交聚焦。
2. 按 [PR 模板](.github/pull_request_template.md)完成四象限测试自检。
3. 面向 `main` 提交 PR，双平台 CI 绿色后等待 review。

## Issue

- Bug 报告请附复现步骤、环境信息与相关日志；涉及环境探测时附上 `opp-core feature-availability` 的 JSON 输出。
- 功能建议请说明动机与期望的接口形态（service 函数签名或 HTTP 路由 / 事件名）；核心能力优先，纯 UI 交互建议更适合放在对应前端项目中。

## 安全与隐私

- 任何暴露到进程外的接口必须走 `Server::with_token`，服务只绑定回环地址；请不要提交移除鉴权或放开监听范围的改动。
- 绝不在 issue、PR、日志或测试数据中上传令牌（`core.token`）、密钥、账号数据或其他个人数据；粘贴日志前请脱敏。
