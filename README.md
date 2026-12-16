# opp-core

osu! 工具集 [OPP](https://github.com/osuplusplus/OPP) 的无界面核心：纯 Rust 库 + 本地 JSON-RPC 服务，不依赖任何 UI 框架（也不依赖 Tauri）。

## 当前状态

正在从 OPP 抽取：目前包含基础设施（错误契约、日志、事件总线、全局执行器、宿主钩子）、op 注册表与 `#[opp_core::op]` 宏，以及可选的本地 JSON-RPC 服务骨架（`server` feature，尚无鉴权，暂不可对外使用）；功能模块分批迁入。公开签名以 `docs/op-contract.md` 为准。

## 开发命令

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## 目录结构

- `crates/opp-core` — 核心库（错误契约、事件总线、运行时、宿主钩子、op 注册表、可选本地 RPC 服务）。
- `crates/opp-core-macros` — `#[op]` 与 `register_ops!` 过程宏。
- `docs/op-contract.md` — Phase 0 接口规格。

## 许可证

MIT，见 `LICENSE`。
