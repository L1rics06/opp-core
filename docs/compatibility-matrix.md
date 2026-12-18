# 平台与客户端兼容性矩阵

范围：`infrastructure/platform.rs` 的平台判断与进程探测、`features/local_analysis` 的客户端判断
（`LocalClient` / `LocalSourceAdapter` / `sources.json` 覆盖）、`features/environment` 的功能可用性
判定与 `features/game_session` 的安装解析 / 启动。矩阵四象限 =
操作系统（Windows / Linux）× osu! 客户端（stable / lazer）。当前仅适配
Windows 与 Linux（`current_os()` 只承诺这两者，macOS 未适配）。

## 判定入口

| 判定 | 位置 |
| --- | --- |
| 平台常量 / 能力开关 | `platform::current_os`、`platform::capabilities` |
| 客户端枚举与能力级别 | `local_analysis::models::{LocalClient, LocalCapabilities}` |
| 安装 / 数据目录探测 | `platform::{stable_install_candidates, lazer_install_candidates, lazer_data_root, resolve_lazer_data_root}` |
| 数据源校验（Auto / Override） | `local_analysis::sources::{SourceResolver, resolve_stable, resolve_lazer_with_ini, launch_path}` |
| 进程检测（三态） | `platform::game_process_state` / `ProcessState`；旧 bool 接口 `game_process_running`、`windows_tasklist_running`、`unix_cmdline_running`、`named_process_running`、`tosu_process_ids`、`obs_process_running` |
| 功能可用性评估 | `environment::{feature_availability, evaluate, Facts}`，HTTP 入口 `GET /v1/feature-availability`，CLI 等价入口 `opp-core feature-availability` |
| 启动目标解析 | `game_session::{resolve_client_install, launch_target}`（统一经 `sources::launch_path` 校验安装身份） |

## 进程检测：三态语义

`platform::game_process_state(client)` 返回 `ProcessState`：

| 状态 | 含义 |
| --- | --- |
| `Running` | 枚举确认存在归属到目标客户端的同名进程 |
| `Stopped` | 枚举确认不存在同名进程（唯一允许断言「未运行」的情形） |
| `Unknown` | 枚举失败、同名进程镜像路径读不到或目录特征两不匹配——目标可能恰在其中 |

- Windows：stable 与 lazer 可执行文件同名（`osu!.exe`），用 ToolHelp32 枚举全部
  同名进程，`QueryFullProcessImageNameW` 读取完整镜像路径，按进程所在目录的
  安装产物归属（lazer 特征：`osu!.dll` / `osu.Game.dll` / `osu!.runtimeconfig.json` /
  `osu!.deps.json` / `sq.version` 任一；stable 特征：`osu!.db` 或 `Songs`；两类特征
  同时出现按 lazer 归属）。
- Linux：按 `/proc` comm 匹配（stable 以 `osu!.exe` 结尾；lazer 为 `osu!` /
  `osu-lazer`）；comm 缺失（进程恰在扫描间隙退出）跳过，枚举或读取失败返回
  `Unknown`。
- 旧接口 `game_process_running` 只在 `Running` 时返回 `true`（`Unknown` 与
  `Stopped` 均为 `false`）。

**执行前重验**：涉及文件写入的功能在真正动手前再次查询进程状态。`lazer_dedupe`
扫描阶段只拒绝 `Running`（只读扫描允许状态不明）；实际链接（写）前重验，仅
`Stopped` 放行，`Running` 报 `LAZER_RUNNING`，`Unknown` 报 `LAZER_STATE_UNKNOWN`
拒绝——宁可拒绝也不与可能在写的游戏竞争。

## 功能可用性查询（feature-availability）

只读接口，判定与探测均无副作用：可写性只做目录存在 + 只读位元数据检查，不落盘
临时探测文件；可读性用 `read_dir`；外部组件（ffmpeg / danser）查设置中的路径或
`PATH`。与判定无关的探测不触发 I/O（客户端不匹配、功能未迁移时直接短路）。

请求示例（需 Bearer 令牌）：

```
GET /v1/feature-availability?client=stable&feature=game_launch
Authorization: Bearer <token>
```

`client` 只接受 `stable` / `lazer`，`feature` 为 snake_case 标识；非法值返回
400 + `INVALID_ARGS`。响应字段：`feature`、`status`、`reason_code`、`message`、
`suggested_action`。CLI 等价用法：`opp-core feature-availability --client stable
--feature game_launch`（复用同一判定函数，输出同一 JSON 后退出）。

`feature` 取值与判定规则（`environment::evaluate`，纯函数，按序短路）：

| feature | 规则 |
| --- | --- |
| `game_launch` | 安装可解析（`resolve_client_install`）→ available / missing_configuration |
| `beatmap_import` | stable：谱面目录可写；lazer：可启动 |
| `local_read` | 数据目录可读（stable 谱面目录 / lazer `files` 仓库） |
| `collection_write` | 仅 stable：目录可写且进程确认已停 → available；Running → temporarily_blocked；Unknown → detection_failed；lazer → unsupported（收藏为只读镜像） |
| `lazer_dedupe` | 非 lazer → unsupported；进程 Running → temporarily_blocked；Unknown → detection_failed；已停且可写 → available；不可写 → missing_configuration |
| `stable_video_fix` | 非 stable → unsupported；缺 ffmpeg → missing_dependency；不可写 → missing_configuration；Running → temporarily_blocked；Unknown → detection_failed；已停 → available |
| `danser_render` | 必须同时找到 Danser 和 FFmpeg，缺少任一程序时返回 missing_dependency |
| `tosu_start` | 检查运行状态、程序路径和托管所需权限 |
| `tosu_stop` | 只允许停止当前服务托管的实例，外部实例不可停止 |
| `obs_connect` | 检查 WebSocket 地址和本地 OBS 进程，不发起连接或验证密码 |
| `file_association` / `display_gamma` | 仅 Windows available，其余 unsupported（桌面壳职责） |

状态集合：`available`、`unsupported`、`missing_configuration`、
`missing_dependency`、`temporarily_blocked`、`detection_failed`；`checking`
仅供宿主异步探测期间占位展示，评估函数不会产出。

## 四象限矩阵

| | osu! stable | osu! lazer |
| --- | --- | --- |
| **Windows** | 支持安装探测、手动覆盖、本地资源和成绩读取 | 支持 Realm 索引与 files 内容寻址；进程检测三态可用（同名镜像按安装产物归属） |
| **Linux** | ⚠ 依赖 osu-wine 布局；wine 才可运行游戏 | ⚠ 数据目录探测可用，安装目录 / 版本识别弱；进程检测三态可用 |

### Windows × stable

- 探测条件：注册表卸载项 `DisplayName == "osu!"`（HKCU/HKLM 及 WOW6432Node，
  `InstallLocation` 缺失时回退 `UninstallString` 提取目录），回退
  `%LOCALAPPDATA%\osu!`；校验目录含 `osu!.exe` 或 `Songs`。
- 条件：`BeatmapDirectory` 从最近修改的 `osu!.*.cfg` 读取，支持相对 / 绝对路径；
  版本取 `LastVersion`；成绩走 `scores.db` 解析器（stable 专用）。
- 风险：多用户多份 `osu!.*.cfg` 时按 mtime 取最新，若最新文件不含目标键会
  跳过旧文件（有键的旧配置被忽略）；注册表 `DisplayName` 改名（如自定义
  目录名）会漏检，只能靠 LOCALAPPDATA 兜底或手动覆盖。

### Windows × lazer

- 探测条件：注册表 `DisplayName` 含 `osu!` 且含 `lazer` 或恰为 `osu!`，回退
  `%LOCALAPPDATA%` 下 `osu` / `osu!` / `osulazer`；数据根固定
  `%APPDATA%\osu`，`storage.ini` 的 `FullPath` 存在时无条件覆盖。
- 条件：数据根必须同时含 `client.realm` 与 `files`；安装目录判定
  `looks_like_lazer_install`：根目录 `sq.version`、根目录带标记 `osu!.exe`、
  或 `current/` 布局（`current/` 内含 `osu!.exe` / `sq.version` / 五标记之一，
  或根目录有 `osu!.exe`）。版本取 `sq.version` 的 `<version>` 标签（根目录或
  `current/` 均可）。
- 启动解析（`game_session` 经 `sources::launch_path`）：数据根 / 平台候选 /
  全部 lazer 卸载注册表项依次尝试；`current/` 优先、再安装根，候选目录的
  `osu!.exe` 必须与五标记之一（`osu!.dll` / `osu.Game.dll` /
  `osu!.runtimeconfig.json` / `osu!.deps.json` / `sq.version`）同目录才可
  启动，无标记 exe 不因 `current/` 存在或父目录 `sq.version` 被启动；手动
  选中 `current/` 子目录时回退其安装根；绝不回退到 stable 目录。
- 进程检测：见上文三态语义；双客户端同装时按安装产物归属，归属失败判
  `Unknown`。
- 去重防护：`lazer_dedupe` 扫描阶段拒绝 `Running`；写入前重验，仅 `Stopped`
  放行，`Unknown` 报 `LAZER_STATE_UNKNOWN`。

### Linux × stable

- 探测条件：仅认 `XDG_DATA_HOME`（或 `~/.local/share`）下的
  `osu-wine/osu!` 布局；无注册表等价物。
- 条件：游戏命令固定 `osu-wine`（`game_command`）；校验仍要求
  `osu!.exe` 或 `Songs`，wine 目录满足。进程检测按 `/proc` comm 以
  `osu!.exe` 结尾判断。
- 风险：非 osu-wine 方案（手动 wine prefix、lutris）完全探测不到；
  `stable_install_candidates` 只有单一候选，无兜底。

### Linux × lazer

- 探测条件：数据根 `~/.local/share/osu`（含 `client.realm` + `files`），
  `storage.ini` 逻辑同 Windows；安装候选仅 `data_dir/osu`，而
  `looks_like_lazer_install` 要求 `sq.version`、带标记 `osu!.exe` 或
  `current/` 布局 —— Linux 上该目录通常是数据根而非安装目录，故
  `install_root`/`version` 多为 `None`（不影响 `valid`，仅缺版本展示）。
- 条件：游戏命令 `osu-lazer`；进程检测 comm == `osu!` 或 `osu-lazer`，
  探测失败判 `Unknown`，防护有效。
- 风险：AppImage / 包管理器布局的安装目录识别无候选；`sq.version` 不存在
  时版本为空。

## 客户端能力层

`LocalCapabilities::for_client` 当前两客户端全部 `Full`，仅 `realm_index`
lazer 为 `true`。它描述扫描器读取可靠性，不是功能开关；功能开关以上文
feature-availability 判定为准。

## 按功能 × 客户端支持

| 功能 | stable | lazer | 平台条件 |
| --- | --- | --- | --- |
| 曲库扫描 / 相似度 / PP | ✅ | ✅ | 双平台 |
| 曲包导入（.osz） | ✅ `beatmap_import`（`POST /v1/library/import`） | ❌ 未实现 | 双平台 |
| 皮肤工坊 | ✅（`ensure_stable` 拒绝 lazer） | ❌ | 双平台 |
| 本地成绩 | ✅ `scores.db` | ❌ | 双平台 |
| 训练谱面 | ✅（默认 Stable） | ⚠ 有 client 字段，实际落 Songs | ffmpeg 必需（`POST /v1/trainer/generate`） |
| lazer 去重 / 磁盘占用 | 只读 stable 根 | ✅ | `/v1/lazer/*`；硬链接检测双平台实现，写入前重验、状态不明即拒绝 |
| 客户端启动 / .osz 打开 / 回放读取 | ✅ | ✅ | `game_session`（服务已迁，HTTP 路由未接） |
| tosu 集成 | ✅ | ✅ | `/v1/tosu*`（`Core.tosu`），提权校验仅 Linux |
| OBS 集成 | ✅ | ✅ | `/v1/obs*`（`Core.obs`） |
| 收藏夹读写 | ✅ `collection.db` 读/写回、备份恢复、stable 同步 | ⚠ Realm 只读镜像，可导出独立 Stable 格式包供 lazer 一键导入 | 写回仅 stable（`collection_write` 判定）；服务已迁，路由未接 |
| danser 回放渲染 | ✅ stable 回放 | ✅ lazer 回放（谱面/皮肤暂存后渲染） | `Core.danser` 渲染队列，FFmpeg 必需；服务已迁，路由未接 |
| FFmpeg / 编码器探测 | ✅ | ✅ | `encoders`（按 FFmpeg 路径缓存），客户端无关；路由未接 |
| 在线谱面批量下载 | ✅（`client=stable` 导入） | ✅（`client=lazer` 导入） | 缺省只存 .osz 到显式 `destination`；服务已迁，路由未接 |
| 音乐队列 | ✅ | ✅ | `MusicQueue` 纯 Rust 队列/模式导航/来源回退；解码与硬件播放由宿主实现 |
| 比赛图池 | 客户端无关 | 客户端无关 | rino/opp/romai（`Core.romai_pools`），导入目标随收藏夹；路由未接 |

## 平台能力开关

`Capabilities`（`GET /v1/capabilities`）：`display_gamma` 与
`file_association` 仅 Windows（依赖 GDI / 注册表）；Linux 全 false，前端据此
隐藏入口。代理发现顺序 环境变量 → Windows 注册表系统代理 → 本机 7890 探测
（Linux 无系统代理步骤）。数据库目录校验拒绝网络卷（Windows UNC / 网络盘、
Linux nfs/cifs/9p 等挂载黑名单），双平台均有。

## 风险汇总

1. Windows 同名进程归属失败（镜像路径读不到、目录无任何特征）时只能判
   `Unknown`：去重等写操作会被保守拒绝（宁拒勿损），但探测失效（如权限
   不足）会直接挡掉功能；真实环境命中率待实测。
2. Linux 客户端安装目录识别覆盖面窄（stable 仅 osu-wine，lazer 基本无），
   依赖手动覆盖兜底。
3. `LocalCapabilities` 是扫描器可靠性评级，不是功能开关；功能开关以
   feature-availability 判定为准。
4. `latest_stable_config_value` 的 mtime 策略在多配置文件场景可能取错键。

## 待验证清单

- [ ] Windows 真实环境下同名进程归属准确性（stable/lazer 同装、进程句柄打不开）。
- [ ] osu-wine 真实目录与 `osu!.exe` 存在性（Linux stable）。
- [ ] AUR / AppImage / Flatpak lazer 布局的安装目录与版本文件位置。
- [ ] lazer `storage.ini` 自定义 `FullPath` 在双平台的覆盖 / 重置流程。
- [ ] macOS 未适配：`current_os()` 返回 `macos` 时各探测均为空候选，需决定
      明确报错还是静默降级。
