# 迁移进度盘点

本页以 [opp-core `f8a89d7`](https://github.com/L1rics06/opp-core/commit/f8a89d7b54826cc2f2ac4c5f09f515a74a5bb2d8) 和 [OPP `be28511`](https://github.com/osuplusplus/OPP/commit/be285117577c79e20cd62585bcd9bdf679964581) 为基线。下表的状态描述 Rust 侧实现，HTTP 列单独列出服务接口。桌面接入范围见[桌面谱库接入](desktop-library.md)。

| 阶段 | 已验证 | 仍需验收 |
| --- | --- | --- |
| 核心生命周期和恢复 | 已合入核心 `main`。统一目录锁、启动监听、索引恢复、关闭等待和收藏跨文件回滚，双平台 CI 通过 | 真实断电和文件系统损坏 |
| 桌面谱库接入 | 已推送桌面功能分支。38 个命令保留前端参数和返回类型，复用核心的谱库、数据库、成绩和皮肤工坊 | 桌面 Linux、真实窗口与大库性能，尚未合入桌面 `dev` |

## 1. 已迁入

### 1.1 运行设施

| 位置 | 模块 | 说明 |
|---|---|---|
| `src/` 顶层 | `core` `lifecycle` | 装配服务，协调启动、恢复和关停 |
| `src/` 顶层 | `events` `runtime` `hooks` `error` | 进程内事件总线、可安装 tokio 运行时、宿主钩子、`CommandResult` |
| `infrastructure/` | `http` `osu_api` `proxy` | 出站 HTTP、osu! API 授权/令牌、代理自动发现 |
| `infrastructure/` | `storage` `logging` | `StateStore`（设置/缓存/引导记录）、JSONL 日志 |
| `infrastructure/` | `tasks` `flights` `lazy_mutex` | `blocking_io` 线程池、singleflight 去重、可重试延迟初始化 |
| `infrastructure/` | `platform` `community_client` `local_database` | 平台能力探测与进程三态检测、BeatmapHub 复用客户端、可重建 SQLite 索引 |

### 1.2 domain

`models`（含 `defaults`）、`playlist`、`tournament`——跨 feature 稳定模型已抽平。

### 1.3 features（业务逻辑，均已注册进 `Core`）

| feature | 状态 | HTTP 路由 | 备注 |
|---|---|---|---|
| `account` | ✅ 完整 | `/v1/account*`（OAuth、凭据、资料、成绩、头像、缓存） | 凭据走系统密钥环 |
| `settings` | ✅ 完整 | `/v1/settings*` | 含引导标记 |
| `local_database` | ✅ 完整 | `/v1/local_database*`、`/v1/library/storage`、`/v1/library/migrate` | 状态机服务 |
| `local_analysis` | ✅ 完整 | `/v1/library/*`（谱面/皮肤扫描、查询与资源访问） | 本地库核心，被 trainer/import 复用 |
| `local_scores` | ✅ 完整 | `POST /v1/library/scores/refresh` | 只读成绩目录 |
| `skin_workshop` | ✅ 完整 | `/v1/library/skins/*`、`/v1/skin_workshop/*` | OSK 导入、原子发布 |
| `similarity` | ✅ 完整 | `/v1/similarity/*` | 数据集加载/查询/推荐 |
| `translation` | ✅ 完整 | `/v1/translation/*` | Google 免费端点/腾讯/百度/OpenAI 兼容 |
| `tablet_driver` | ✅ 完整 | `/v1/otd*` | OpenTabletDriver 进程与配置 |
| `music_playlists` + `netease_playlist` | ✅ 完整 | `/v1/playlists*` | 链接识别、网易云歌单 |
| `osekai` | ✅ 完整 | `/v1/osekai/*` | 奖章原始 JSON |
| `beatmap_import` | ✅ 完整 | `POST /v1/library/import` | .osz 校验导入（经 `archive_guard`） |
| `trainer` | ✅ 完整 | `POST /v1/trainer/generate` | 训练谱面生成 |
| `tosu` | ✅ 完整 | `/v1/tosu*`（状态、日志、可执行路径、启动/停止） | `Core.tosu`（`TosuRuntime`）；提权校验仅 Linux |
| `obs` | ✅ 完整 | `/v1/obs*`（状态、连接、场景、刷新） | `Core.obs`（`ObsRuntime`） |
| `environment` | ✅ 完整 | `GET /v1/feature-availability` | 功能可用性判定：纯函数评估 + 无副作用只读探测 |
| `game_session` | ⚠️ 服务已迁 | 无 | 安装解析、客户端启动、.osz 打开、媒体/回放读取就绪，路由未接 |
| `community` | ⚠️ 服务已迁 | 无 | 赛事浏览与房间管理逻辑在库，路由未接 |
| `collections` | ✅ 完整 | 无 | stable `collection.db` 读写、备份/恢复、stable 同步；lazer Realm 只读镜像；独立 Stable 格式导出包供 lazer 导入（`Core.collections` + 任务取消标志） |
| `danser` | ✅ 完整 | 无 | 发现/状态/profile、渲染队列批量入队/取消/进度事件（`Core.danser`，事件 `danser-render-progress`） |
| `encoders` | ✅ 完整 | 无 | FFmpeg 状态与编码器能力探测（按路径缓存）；模块函数，不占服务字段 |
| `music_player` | ✅ 队列核心 | 无 | `MusicQueue` 纯 Rust 队列构建/合并、播放模式导航、来源回退；音频解码与硬件播放按约定由宿主实现，core 无播放代码 |
| `tournament_pools` | ✅ 完整 | 无 | rino/opp 拉取、romai 缓存客户端（`Core.romai_pools`）、本地优先导入与快照持久化 |
| `online_beatmaps` | 批量服务 | 无 | 搜索/收集/详情/背景图（`Core.online_artwork`）/镜像状态/批量下载与取消（`Core.beatmap_download`）；下载 `destination` 显式指定，`client` 缺省只存 .osz、指定后导入该客户端 |

### 1.4 tools 与 server/cli

- `tools/`：`archive_guard`（压缩比防护，被 import/skin_workshop/online_beatmaps 共用）、`mania_converter`、`mania_lanes`、`pp_calc`（`/v1/tools/*`）、`lazer_dedupe`（`/v1/lazer/dedupe*`）、`lazer_disk_usage`（`/v1/lazer/disk_usage`），均有路由。
- `server/`：auth（恒定时间令牌）、guard（回环校验）、events（WebSocket 推送）、params/error/test_support；`/v1` 下方法级端点明细见 `docs/architecture.md` §5.1。
- `opp-core-cli`：`serve` / `capabilities` / `feature-availability`，含 `core.token`、`core.port`、`core.lock` 生命周期。`feature-availability --client <stable|lazer> --feature <标识>` 初始化 `Core` 后复用 `environment::feature_availability`，输出与 HTTP 相同的 JSON 后退出。

## 2. 早期迁移记录

- `4e8b031`：进程检测三态化（`ProcessState`，Windows 按安装产物归属同名进程）；lazer 写操作在状态不明时拒绝。
- `8d38811`：区分 lazer 安装根与数据根；`sources::launch_path` 统一解析并校验启动路径。
- `8692e1c`：`game_session` 启动目标与 `environment` 功能可用性判定共享同一解析；`/v1/feature-availability` 鉴权查询。
- `6b3ed29`：并入 M5 `12bc5b9`（tosu/OBS）。

- `03daf21` 统一启动与进程识别使用的 lazer 文件标记，优先验证 current 目录。
- `c2c0497` 添加 CLI 功能可用性查询。
- `ba3f6e6` 接入 tosu 管理权限、OBS 连接条件及 Danser 双依赖检查。
- 本批并入六组 feature 模块（`collections`、`danser`、`encoders`、`music_player`、`tournament_pools`、`online_beatmaps` 批量下载），注册点已进 `core.rs` / `features/mod.rs`；`environment` 的 `collection_write` 由恒 unsupported 改为真实判定（仅 stable，进程须确认已停）。HTTP 路由均未接。

## 3. 验证状态

- [核心 CI](https://github.com/L1rics06/opp-core/actions/runs/50738620375) 在 Windows 和 Ubuntu 22.04 通过格式检查、Clippy、全特性测试和无 `server` 特性的嵌入式测试。
- 桌面分支在 Windows 本地通过 Rust 测试 300 项，另有 10 项忽略。前端测试 554 项通过。格式检查、Clippy、ESLint、前端和桌面调试构建均通过。
- 旧版生成的合成 Stable 谱库在新版桌面、独立 HTTP 服务与回退后的旧版中返回一致的数据库身份、摘要和缺图结果。复现步骤见[升级和回退](desktop-library.md#怎样验证升级和回退)。

## 4. HTTP 缺口与桌面保留能力

1. `game_session` 的 HTTP 路由（服务与单测已就绪，属后续 R 阶段）。
2. `community`（赛事/房间）的 HTTP 路由——服务层已就绪，等后续 R 阶段。
3. 本批六组的 `/v1` 路由全部未接：Rust 服务已就绪，属后续 R 阶段（Rust 服务与 HTTP 层分开盘点）。
4. 音乐播放仅迁入 `MusicQueue` 队列核心：音频解码、播放输出与系统集成按 AGENTS.md 留在宿主壳，core 无硬件播放代码。
5. 后续迁移包括跨任务的下载队列、收藏分享码与归档导入，以及宿主侧契约测试。
6. 明确不迁（留在 OPP 桌面壳）：窗口管理、托盘、全局热键、剪贴板、系统媒体集成、自更新（见 AGENTS.md "Stays Out of Core"）。
