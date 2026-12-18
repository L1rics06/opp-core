# 平台架构

opp-core 的分层与 HTTP 约定见 `docs/architecture.md`（权威文档）。本文件描述平台层面的内容：部署形态、宿主集成契约、数据与安全边界，以及多 worktree 并行迁移的工作方式。

## 1. 部署形态

```text
┌─────────────────────────────┐    ┌──────────────────────────────┐
│ OPP 桌面壳（Tauri，另一仓库） │    │ 其他宿主：GPUI 壳 / Flutter、  │
│  窗口·托盘·热键·剪贴板        │    │ Electron 客户端 / 纯后端部署   │
│  系统媒体·自更新             │    └──────────────┬───────────────┘
│        │ 直接链库（Rust）    │          HTTP + WebSocket 事件    │
└────────┼────────────────────┘  /v1/* · 127.0.0.1 · Bearer     │
         ▼                          ▼（opp-core serve 进程）      │
   ┌──────────────────────────────────────────────────────────┐
   │ opp-core（本仓库）：features 业务逻辑 + server + 运行设施    │
   └──────────────────────────────────────────────────────────┘
```

三种使用方式共享同一套业务逻辑，业务代码只写一份：

1. **Rust 宿主直接链库**：构造 `Core`，调用 service 函数，订阅事件总线转发给界面。
2. **HTTP 客户端**：`Server::with_token` 起 `/v1` 服务，事件经 `/v1/events` WebSocket 推送；任何语言可用。
3. **CLI 独立进程**：`opp-core serve` 把方式 2 开成常驻服务（回环监听）；
   `capabilities` 与 `feature-availability` 提供输出 JSON 后即退的一次性查询。

## 2. 宿主集成契约

宿主（无论哪种形态）按以下顺序接入：

| 步骤 | 接口 | 说明 |
|---|---|---|
| 1 | `runtime::install(handle)` | 安装宿主 tokio 运行时；不装则 core 自建私有运行时 |
| 2 | `Core::new(data_dir)` | 同步装配全部服务（`core.rs`）；后台任务与统一 shutdown 待后续阶段加入 |
| 3 | `hooks: HostHooks` | core→宿主反向调用：窗口显隐、恢复主窗口、窗口可见性查询 |
| 4 | `subscribe()` / `emit` | 事件总线 `EventEnvelope { name, target, payload }`；事件名是对外契约 |

宿主保留的能力（永不进 core）：窗口、托盘、全局热键、剪贴板、系统媒体集成、自更新。

## 3. Core 装配图

`Core::new` 的服务字段与依赖关系（`core.rs`）：

```text
StateStore ──────────┐
LocalDatabaseService ├─→ LocalAnalysisService ─→ SkinWorkshopService
data_dir ────────────┘        （缩略图上限读自 store 设置）
OsuApi · AvatarCache · CredentialStore · OAuthRuntime · token_refresh
TranslationService · OtdRuntime · ProviderRegistry · LocalScoreService · SimilarityRuntime
TosuRuntime · ObsRuntime · DanserRuntime · CollectionService（+ collection_task_cancel）
OnlineArtworkCache · beatmap_download 取消槽 · RomaiPoolsClient
```

关键约束：装配在宿主启动阶段同步完成；`local_analysis` 与 `local_database` 双向挂接后 `skin_workshop` 才能构造；新 feature 迁入时在此加字段、在 `features/mod.rs` 加声明。`environment` 与 `game_session` 不占服务字段，以模块函数（参数为 `&Core`）提供：`environment::feature_availability` 做无副作用的只读探测与功能可用性判定（HTTP 入口 `GET /v1/feature-availability`），`game_session` 承担客户端安装解析、启动、.osz 打开与媒体/回放读取。`encoders`、`tournament_pools::service`、`online_beatmaps::commands` 同样是 `&Core` 模块函数；`music_player::MusicQueue` 是宿主直接使用的纯 Rust 队列类型（无音频解码与硬件播放），不占字段。

## 4. 数据面

- **数据目录**（CLI 默认 `%APPDATA%\opp-core` 或 `$XDG_DATA_HOME/opp-core`）下：`StateStore` JSON 状态、JSONL 日志、头像缓存、缩略图缓存、可重建的 SQLite 本地索引、`core.token` / `core.port` / `core.lock`。
- **凭据**：osu! OAuth client secret 等存系统密钥环（`CredentialStore`），不落数据目录、不进日志。
- **可重建原则**：SQLite 索引与各缓存损坏后均可由源数据（osu! stable 客户端目录）重建；`StateStore` 是唯一手写状态。

## 5. 安全边界

- 对外服务必须 `Server::with_token`：`/v1` 全部要求 `Authorization: Bearer`；WebSocket 以首帧 `{"auth":...}` 认证；`Host`/`Origin` 非回环返回 403；监听只允许回环地址。`Server::new`（无令牌）仅限进程内测试。
- 归档输入（.osz/.osk/镜像元数据）统一经 `tools::archive_guard` 的压缩比与体积防护，防解压炸弹。
- 出站请求自动发现代理（环境变量 / 系统代理 / 本机 7890）。

## 6. 并发模型

- 后台任务一律 `runtime::spawn` / `runtime::spawn_blocking`；同步磁盘操作在 HTTP 层经 `tasks::blocking_io` 卸载。
- 计算走独立线程池，异步运行时只做等待；同键并发加载经 `flights`（singleflight）去重，不缓存结果。
- 令牌刷新、训练谱面生成等用互斥锁保证单飞。

## 7. 并行迁移流程

各阶段在独立 git worktree 分支上并行开发，基线对齐 `main` 合并点：

- **协作方**：执行者只写代码与单测，不改 `core.rs` / `features/mod.rs` / `server/mod.rs` 注册点，不跑 cargo；协调者负责注册模块、编译测试与合并提交。
- **注册点清单**（合并时协调者检查）：`core.rs` 服务字段、`features/mod.rs` 模块声明、`server/mod.rs` 路由、`docs/architecture.md` §5.1 接口表、本仓库 `features/<x>/` 内的模块级测试。
- **阶段门禁**：每个阶段以双平台 CI 全绿（fmt/clippy/test）为完成标志，见 AGENTS.md；平台条件代码必须带对应 `#[cfg]` 否则另一平台 dead_code。

## 8. 当前状态

迁移进度与剩余依赖见 `docs/migration-progress.md`（随阶段更新）。分支 `codex/core-platform`（`6b3ed29` 起）已并入 R4 `1c62115`（工具路由）、M5 `12bc5b9`（tosu/OBS 及路由）与三态进程检测等增量；`6b3ed29` 之后并入本批六组 feature 模块（collections、danser、encoders、music_player、tournament_pools、online_beatmaps 全量业务）并注册进 `Core`，HTTP 路由未接。阶段完成以本分支自身的双平台 CI 全绿为准，main 的 CI 结果不代表本分支状态。
