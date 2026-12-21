---
title: 快速开始
---

# opp-core 使用指南

opp-core 把 osu! 谱库、成绩、皮肤和工具集成放进一个无界面的 Rust 库。可以直接嵌入 Rust 应用，也可以启动本机服务，让其他语言的客户端通过 HTTP 和 WebSocket 接入。

## 先试一次只读查询

安装 Git 和稳定版 Rust。Ubuntu 上还需要 `libdbus-1-dev` 和 `pkg-config`。在终端运行下列命令，首次编译需要一些时间。

```bash
git clone https://github.com/L1rics06/opp-core
cd opp-core
cargo run -p opp-core-cli -- capabilities
```

看到 JSON 输出后，可以继续检查这台机器能否启动 lazer。即使没有安装游戏，也可以查看不可用的原因。这条命令不会启动游戏。

```bash
cargo run -p opp-core-cli -- feature-availability --client lazer --feature game_launch
```

## 接入本机 API

在仓库根目录启动服务，保持终端打开。

```bash
cargo run -p opp-core-cli -- serve --listen 127.0.0.1:39611
```

在第二个终端运行 `curl http://127.0.0.1:39611/healthz`，收到 `ok` 表示服务已就绪。用 Ctrl+C 停止服务。

访问 `/v1` 接口时，客户端从数据目录读取 `core.token` 并使用 Bearer 认证。WebSocket 连接在第一帧认证。请勿把令牌写进网页、日志或问题报告。具体请求格式和路径见[架构与接口](architecture.md)。

## 接下来读什么

| 我想做的事 | 阅读入口 |
| --- | --- |
| 查看 OPP 桌面版如何恢复谱库、判断缺图和验证回退 | [桌面谱库接入](desktop-library.md) |
| 把核心库嵌入 Rust 应用，了解宿主职责 | [宿主与平台](platform-architecture.md) |
| 查清 Stable、lazer 和不同操作系统的限制 | [兼容矩阵](compatibility-matrix.md) |
| 确认某个模块是否已开放 HTTP 访问 | [迁移进度](migration-progress.md) |
| 了解如何让玩家借助 Agent 自定义训练和直播规则 | [Playground 实验设想](playground.md) |

## 参与项目

欢迎[提出问题或分享想法](https://github.com/L1rics06/opp-core/issues/new/choose)。准备提交代码时，请先阅读[贡献指南](https://github.com/L1rics06/opp-core/blob/main/CONTRIBUTING.md)。Wiki 随 `main` 分支的 `docs/` 目录发布，每页底部都可以查看对应的 Markdown 源文件。
