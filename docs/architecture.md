# opp-core 架构与约定

## 0. 原则

- opp-core 是 OPP 后端的核心库：纯 Rust，不依赖 Tauri 或任何 UI 工具包。
- 两种使用方式：Rust 宿主直接调用库（OPP 桌面壳、GPUI 等）；任何语言的客户端通过 HTTP 接口和 WebSocket 事件（Flutter、Electron、浏览器、纯后端部署）。
- 全部是手写的普通代码：没有过程宏，没有代码生成，没有命令登记表。

## 1. 分层

```text
domain/           跨 feature 的稳定模型
features/<x>/     models / adapters / service —— 业务逻辑
infrastructure/   网络、存储、平台、日志、任务池
core.rs           Core：服务容器
events.rs runtime.rs hooks.rs error.rs
server/           （cargo feature `server`）HTTP 接口与 WebSocket 事件
```

依赖方向：`server → features → domain + infrastructure`。只有 `server/` 依赖 axum；`features/` 与 `infrastructure/` 里不得出现 axum 或 Tauri 类型。

## 2. feature 与服务函数

- 业务逻辑写在 feature 的服务函数里：普通函数或服务类型的方法，参数是普通 Rust 类型或 `models.rs` 里的模型，返回 `CommandResult<T>`。
- 需要其他服务时，参数写 `&Core`（或具体服务的引用）。不要用全局状态在 feature 之间传递服务。
- 薄封装放在调用方：Tauri 命令在宿主仓库（OPP），HTTP 处理函数在 `server/`。两者都只做"解析输入 → 调用服务函数 → 输出结果"，不写业务逻辑。
- 供宿主与 `server/` 使用的类型和函数用 `pub`；模块内部实现保持私有。

## 3. Core 与长期宿主

桌面和 CLI 使用同一套生命周期。由宿主在首次调用之前安装 Tokio 句柄，所有命令、事件转发和可选 HTTP 服务共享一个 `Arc<Core>`。

```rust
use opp_core::{Core, CommandResult, runtime};
use std::{path::Path, sync::Arc};

async fn run_host(data_dir: &Path, exit: impl Future<Output = ()>) -> CommandResult<()> {
    runtime::install(tokio::runtime::Handle::current());
    let core = Arc::new(Core::new(data_dir)?);
    let started = core.start().await;
    if started.is_ok() {
        // 宿主在此开放命令入口。HTTP 使用 Server::with_token(Arc::clone(&core), token)。
        exit.await;
    }
    core.request_shutdown();
    // 在这里收回宿主启动的命令、音频和窗口任务，保持执行器可用。
    let stopped = core.shutdown().await;
    started.and(stopped)
}
```

- `Core::new` 同步装配服务，在读取可写状态前锁定数据目录。Core 与克隆出的设置、收藏和数据库服务共享锁，最后一个持有者释放时解锁。使用同一目录的另一个 Core 会得到 `DATA_DIR_LOCK_FAILED`，包括需要构造 Core 的一次性 CLI 命令。正在使用的目录通过现有宿主查询。不同目录也共享进程级事件总线，产品宿主应保持每进程一个实例。
- `start().await` 等待首次监听注册尝试和索引恢复。并发、重复调用共享一次成功启动。桌面可在后台等待并显示加载状态。一次性查询不调用 start。仅构造 Server 不会代替宿主启动或关闭核心。
- `ready` 表示本轮恢复已完成。逐端检查 `index_load_status`、`library_storage_status` 和来源有效性。未扫描、离线、扫描中或数据不完整时，不能把未命中解释为缺图。显式数据库配置、重试、重新定位统一调用 `features::local_database::{initialize, retry, locate}`，同步调用需交给阻塞线程。配置成功后协调快照迁移，迁移异常通过存储报告和日志诊断。
- 先停止新命令并调用 `request_shutdown()` 通知取消，再等待宿主自己的调用结束。`shutdown().await` 也可以单独调用。它收回监控、实时连接与订阅，取消下载和渲染，清理托管的子进程，等待监听线程、扫描和正在提交的索引，最后关闭数据库。宿主负责日志及执行器的最终退出。超过 15 秒返回 `CORE_SHUTDOWN_TIMEOUT`，可再次等待同一关闭过程。关闭后不能重启同一个实例。
- 不要单独创建第二份数据库或分析服务。旧桌面生涯服务可以克隆 `core.local_database`，音乐队列在启动完成后复用 `core.local_analysis`。所有克隆的服务句柄须在释放 Core 前收回。详细数据清单与恢复方法见[平台架构](platform-architecture.md)。

## 4. 运行设施

- **事件**（`events.rs`）：`emit(event, payload)` / `emit_to(target, event, payload)` 向进程内总线广播，`subscribe()` 订阅。信封 `EventEnvelope { name, target, payload }`，`target` 为 `None` 时序列化省略。载荷在发送处转成 JSON，序列化失败只记一条 warn 日志。宿主把总线事件转发给自己的界面，`server/` 转发到 WebSocket。事件名是对外契约，不要随意改。
- **运行时**（`runtime.rs`）：宿主在第一次使用之前调用 `install(handle)` 安装自己的 tokio 句柄；未安装时 core 自建私有运行时。feature 里的后台任务用 `runtime::spawn` / `runtime::spawn_blocking`，不要直接用 `tokio::spawn`。
- **宿主钩子**（`hooks.rs`）：`HostHooks` trait，用于 core 到宿主的少量反向调用（窗口显隐、恢复主窗口、窗口是否可见）。只在无法避免时新增方法。
- **错误**（`error.rs`）：所有服务函数返回 `CommandResult<T>`。`CommandError` 的 `code` 是稳定的错误码，`message` 是给用户看的中文文案；诊断信息只写日志。

## 5. HTTP 接口约定

- 路由前缀 `/v1`。请求与响应都是 JSON，字段名与 Rust 模型一致（snake_case，不做驼峰转换）。路径中的多词段落同样使用 snake_case（例如 `/v1/local_database`），与 JSON 字段命名保持一致。
- 处理函数用 `axum::extract::State<Arc<Core>>` 取服务容器；请求体用 `ApiJson<T>`，查询串用 `RawQuery`，路径参数用 `Path<String>`。三者解析失败都返回 `INVALID_ARGS`，不使用 axum 自带的纯文本拒绝响应；`server/params.rs` 提供 `u64` 路径参数和必填查询参数的解析。
- 同步且会访问磁盘或进程的服务函数，经 `infrastructure::tasks::blocking_io` 卸载后再调用。
- 处理函数返回 `Result<Json<T>, ApiError>`。`ApiError(CommandError)` 的响应是"状态码 + `CommandError` 的 JSON"。无返回值的服务函数对应 `200` 与正文 `null`（不使用 204）。
- 状态码：

| 条件 | 状态码 |
|---|---|
| `code` 为 `AUTH_REQUIRED` 或 `CREDENTIALS_REQUIRED` | 401 |
| `retry_after_seconds` 有值 | 429 |
| `code` 为 `NETWORK_ERROR` | 502 |
| `code` 为 `IO_ERROR` 或 `INTERNAL_ERROR` | 500 |
| 关闭过程中通过访问控制的新接口请求（`CORE_STOPPING`） | 503 |
| 其他 | 400 |

- `GET /healthz`：200，正文 `ok`（不带前缀）。
- `GET /v1/capabilities`：当前平台能力开关。
- `GET /v1/events`：WebSocket，只由服务端推送。帧格式 `{"event":<名字>,"target":<可选>,"payload":<载荷>}`，`target` 为 `None` 时省略。Ping 回 Pong；客户端发来的消息一律忽略，连接保持。
- **访问控制**：对外服务必须用 `Server::with_token` 构造。
  - `/v1` 下的接口要求请求头 `Authorization: Bearer <令牌>`，令牌用恒定时间比较；缺失或错误返回 401。
  - `GET /v1/events` 的升级请求不要求该请求头：客户端连接后须在 5 秒内发送第一帧 `{"auth":"<令牌>"}`，服务端通过后回 `{"auth":"ok"}` 并开始推送，否则以关闭码 4003 断开。未配置令牌时服务端同样先发 `{"auth":"ok"}`。
  - `/v1` 下的请求若带 `Host` 或 `Origin`，其主机名必须是回环主机（`127.0.0.1`、`localhost`、`::1` 或以 `.localhost` 结尾），否则返回 403；两个头都不带时放行（curl 等非浏览器客户端）。
  - `Server::new`（无令牌）只供进程内测试使用。

## 5.1 命令行 `opp-core`（crate `opp-core-cli`）

```text
opp-core serve [--data-dir <目录>] [--listen <地址>] [--token-file <路径>]
opp-core capabilities
```

- 只允许监听回环地址，默认 `127.0.0.1:0`（端口由系统分配）。
- 令牌保存在 `<数据目录>/core.token`（不存在时生成 64 个十六进制字符），实际端口写入 `<数据目录>/core.port`（Ctrl+C 优雅退出时删除；进程被强制结束时该文件会残留）。
- `Core::new` 持有 `<数据目录>/core.lock` 文件锁。CLI 在取得锁后清除上次异常退出遗留的端口，完成索引恢复后才发布 `core.port`。
- 默认数据目录：Windows 为 `%APPDATA%\opp-core`，其他系统为 `$XDG_DATA_HOME/opp-core` 或 `~/.local/share/opp-core`。

已实现的接口：

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| `GET /v1/settings` | — | `AppSettings` |
| `PUT /v1/settings` | `AppSettings` | `AppSettings` |
| `POST /v1/settings/onboarding` | `{"version": <u32>}` | `AppSettings` |
| `POST /v1/settings/onboarding/{page_id}` | `{"version": <u32>}` | `AppSettings` |
| `GET /v1/account` | — | `AuthStatus` |
| `POST /v1/account/oauth` | — | `PendingOAuth`（登录结果经 `oauth-result` 事件推送） |
| `DELETE /v1/account/oauth` | — | `null` |
| `PUT /v1/account/credentials` | `{"client_id": "...", "client_secret": "..."}` | `SavedCredentials` |
| `POST /v1/account/disconnect` | `{"revoke": false}`（`revoke` 可选，默认 `false`） | `DisconnectResult` |
| `GET /v1/account/profile?ruleset=osu&force_refresh=false` | — | `Cached<OwnProfile>` |
| `GET /v1/account/scores?ruleset=osu&category=best&offset=0&limit=50&force_refresh=false` | — | `Cached<Vec<Score>>` |
| `DELETE /v1/account/cache` | — | `null` |
| `POST /v1/account/avatar` | `{"user_id": 1, "avatar_url": "..."}` | `String` 或 `null` |
| `GET /v1/capabilities` | — | `Capabilities` |
| `GET /v1/osekai/medals` | — | `Value`（Osekai 原始 JSON） |
| `GET /v1/osekai/medals/{medal_id}` | — | `Value`（Osekai 原始 JSON） |
| `GET /v1/osekai/medals/{medal_id}/beatmaps` | — | `Value`（Osekai 原始 JSON） |
| `GET /v1/playlists?link=<url>` | — | `MusicPlaylist` |
| `GET /v1/playlists/netease/{playlist_id}` | — | `MusicPlaylist` |
| `POST /v1/tools/mania/convert` | `{"paths": ["..."]}` | `ManiaConversionResult` |
| `POST /v1/tools/mania/lanes/inspect` | `{"path": "..."}` | `ManiaLaneChart` |
| `POST /v1/tools/mania/lanes/reduce` | `{"path": "...", "keep": [0, 1]}` | `String` |
| `GET /v1/otd` | — | `OtdStatus` |
| `PUT /v1/otd/executable` | `{"path": "..."}` | `OtdStatus` |
| `POST /v1/otd/start` | — | `null` |
| `POST /v1/otd/stop` | — | `null` |
| `POST /v1/otd/backup` | `{"destination_dir": "..."}` | `String` |
| `GET /v1/tosu` | — | `TosuStatus` |
| `GET /v1/tosu/logs` | — | `Vec<TosuLogEntry>` |
| `PUT /v1/tosu/executable` | `{"path": "..."}` | `TosuStatus` |
| `PUT /v1/tosu/lyrics_executable` | `{"path": "..."}` | `TosuStatus` |
| `POST /v1/tosu/start` | — | `null` |
| `POST /v1/tosu/stop` | — | `null` |
| `GET /v1/obs` | — | `ObsStatus` |
| `PUT /v1/obs/connection` | `{"websocket_url": "...", "password": "...", "selected_scene": "..."}`（`password`、`selected_scene` 可选） | `ObsStatus` |
| `GET /v1/obs/scenes` | — | `Vec<String>` |
| `POST /v1/obs/refresh` | — | `ObsRefreshResult` |
| `POST /v1/translation/texts` | `{"texts": ["..."], "target_lang": "..."}`（`target_lang` 可选） | `Vec<TranslationOutcome>` |
| `PUT /v1/translation/credential` | `{"credential": "..."}`（`null` 表示清除） | `null` |
| `POST /v1/translation/test` | — | `TranslationTestResult` |
| `GET /v1/local_database` | — | `LocalDatabaseStatus` |
| `POST /v1/local_database/initialize` | `{"directory": "..."}` | `LocalDatabaseStatus` |
| `POST /v1/local_database/retry` | — | `LocalDatabaseStatus` |
| `POST /v1/local_database/locate` | `{"directory": "..."}` | `LocalDatabaseStatus` |
| `GET /v1/library/storage` | — | `Vec<LocalLibraryStorageStatus>` |
| `POST /v1/library/migrate` | — | `Vec<LocalLibraryStorageStatus>` |
| `GET /v1/library/sources` | — | `Vec<LocalSourceStatus>` |
| `PUT /v1/library/sources/{client}` | `{"path": "..."}` | `LocalSourceStatus` |
| `DELETE /v1/library/sources/{client}` | — | `LocalSourceStatus` |
| `GET /v1/library/index_status` | — | `LocalIndexLoadStatus` |
| `GET /v1/library/summary?client=stable` | — | `LocalLibrarySummary` 或 `null` |
| `POST /v1/library/scan` | `{"client": "stable", "force": false}` | `LocalLibrarySummary` |
| `POST /v1/library/scan/cancel` | `{"client": "stable"}` | `null` |
| `POST /v1/library/scores/refresh` | `{"force": false}` | `ScoreStatus` |
| `POST /v1/library/beatmap_presence` | `{"ids": [1, 2], "client": "stable"}`（`client` 可选） | `Vec<LocalBeatmapPresence>` |
| `POST /v1/library/beatmaps/query` | `BeatmapQuery` | `Page<LocalBeatmapSummary>` |
| `POST /v1/library/beatmap_sets/query` | `BeatmapQuery` | `Page<LocalBeatmapSetSummary>` |
| `POST /v1/library/beatmap_sets/pick_random` | `{"query": <BeatmapQuery>, "exclude_set_key": "..."}`（`exclude_set_key` 可选） | `LocalBeatmapSetSummary` 或 `null` |
| `GET /v1/library/artwork_sample` | — | `Vec<LocalArtwork>` |
| `POST /v1/library/beatmaps/detail` | `{"client": "stable", "resource_id": "..."}` | `LocalBeatmapDetail` |
| `POST /v1/library/beatmaps/path` | `{"client": "stable", "resource_id": "..."}` | `String` |
| `POST /v1/library/beatmaps/background` | `{"client": "stable", "resource_id": "...", "size": "thumbnail"}`（`size` 可选） | data-URL `String` 或 `null` |
| `POST /v1/library/beatmaps/audio` | `{"client": "stable", "resource_id": "..."}` | `LocalBeatmapAudioPayload` |
| `POST /v1/library/beatmap_sets/get` | `{"client": "stable", "set_key": "...", "ruleset": "osu"}` | `LocalBeatmapSetSummary` |
| `POST /v1/library/beatmap_sets/export` | `{"client": "stable", "set_key": "...", "out_dir": "..."}` | `String` |
| `POST /v1/library/skins/query` | `SkinQuery` | `Page<LocalSkinSummary>` |
| `POST /v1/library/skins/detail` | `{"client": "stable", "resource_id": "..."}` | `LocalSkinDetail` |
| `POST /v1/library/skins/preview` | `{"client": "stable", "resource_id": "..."}` | `LocalSkinPreview` |
| `POST /v1/library/skins/asset` | `{"client": "stable", "skin_resource_id": "...", "asset_resource_id": "..."}` | `LocalSkinAssetPayload` |
| `POST /v1/library/skins/asset/replace` | `{"client": "stable", "skin_resource_id": "...", "asset_resource_id": "...", "replacement_path": "...", "save_as_new": false}`（`new_skin_name` 可选） | `null` |
| `POST /v1/library/skins/export` | `{"client": "stable", "skin_resource_id": "...", "out_dir": "..."}` | `String` |
| `POST /v1/library/import` | `{"archive_paths": ["..."]}` | `{"imported": <usize>, "failures": [<String>]}` |
| `POST /v1/skin_workshop/package` | `{"path": "..."}` | `LocalSkinSummary` |
| `POST /v1/skin_workshop/action` | `{"target_skin_resource_id": "...", "mode": <SkinWorkshopWriteMode>, "action": <SkinWorkshopAction>}` | `SkinWorkshopMutationResult` |
| `POST /v1/skin_workshop/preset` | `{"target_skin_resource_id": "...", "mode": <SkinWorkshopWriteMode>, "preset": <SkinWorkshopPreset>}` | `SkinWorkshopMutationResult` |
| `POST /v1/skin_workshop/tree` | `{"client": "stable", "skin_resource_id": "..."}` | `SkinTree` |
| `POST /v1/skin_workshop/part_preview` | `{"client": "stable", "skin_resource_id": "...", "part_key": "..."}` | `SkinPartPreview` |
| `POST /v1/skin_workshop/asset` | `{"client": "stable", "skin_resource_id": "...", "asset_id": "..."}` | `SkinAssetPayload` |
| `POST /v1/skin_workshop/config` | `{"client": "stable", "skin_resource_id": "..."}` | `SkinConfigDocument` |
| `GET /v1/lazer/disk_usage` | — | `LazerDiskUsage` |
| `POST /v1/lazer/dedupe` | `{"dry_run": false}`（`dry_run` 可选，默认 `false`） | `LazerDedupeResult` |
| `POST /v1/lazer/dedupe/cancel` | — | `null` |
| `GET /v1/similarity/index_status?ruleset=osu` | — | `SimilarityIndexStatus` |
| `PUT /v1/similarity/index` | `{"ruleset": "osu", "directory": "..."}`（`directory` 可选，`null` 表示清除） | `SimilarityIndexStatus` |
| `POST /v1/similarity/query` | `SimilarityQueryRequest` | `SimilarityQueryResponse` |
| `POST /v1/similarity/recommend` | `SimilarityRecommendationRequest` | `SimilarityRecommendationResponse` |
| `POST /v1/tools/pp` | `BeatmapCalculationRequest` | `BeatmapCalculationResult` |
| `POST /v1/trainer/generate` | `TrainerRequest` | `TrainerResult` |

## 6. 质量门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

CI 在 `windows-latest` 与 `ubuntu-22.04` 上运行以上三条。
