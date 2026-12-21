---
title: 桌面谱库接入
---

# OPP 桌面谱库接入

OPP 桌面版直接调用 Rust 库。用户打开桌面版时，无需另行启动 `opp-core serve`。音乐播放器、皮肤工坊和谱面查询都从同一份本地索引读取数据。

**适用版本**　本文对应 [OPP 桌面提交 `be28511`](https://github.com/osuplusplus/OPP/commit/be285117577c79e20cd62585bcd9bdf679964581) 和 [opp-core `f8a89d7`](https://github.com/L1rics06/opp-core/commit/f8a89d7b54826cc2f2ac4c5f09f515a74a5bb2d8)。桌面改动已推送到 `codex/desktop-core-library` 分支，尚未合入 `dev` 或发布。

## 启动时发生了什么

1. [桌面启动入口](https://github.com/osuplusplus/OPP/blob/be285117577c79e20cd62585bcd9bdf679964581/src-tauri/src/startup.rs) 安装 Tokio 运行时，把核心事件转发给 Tauri。
2. [AppState](https://github.com/osuplusplus/OPP/blob/be285117577c79e20cd62585bcd9bdf679964581/src-tauri/src/state.rs) 在原应用数据目录创建一个 `Arc<Core>`。核心先取得目录锁，再加载设置、装配数据库和索引。生涯服务跟随同一数据库目录，生涯数据仍保存在独立的 `career.sqlite3` 中。
3. 后台调用 `core.start().await`，先尝试注册文件监听，再恢复 Stable 和 lazer 的缓存。窗口可以先显示。恢复成功且应用仍在运行时，音乐服务才会尝试补建空队列。
4. 退出时桌面通知核心停止，取消事件转发、启动任务和监控，停止音乐和托管的 tosu，等待核心收回扫描、写入和数据库资源，最后关闭日志。

开发新宿主时可参考 [Rust 生命周期示例](architecture.md#3-core-与长期宿主)。桌面版没有开启 HTTP 监听。独立 CLI 和桌面版需要轮流打开同一份测试数据。

## 怎么判断谱库已经恢复

先看全局恢复进度，再看目标客户端的来源、修订和存储状态。全局 `ready` 表示本轮恢复结束，某个客户端仍可能离线或尚未扫描。

| 核对内容 | 桌面 Tauri 命令 | 独立服务接口 |
| --- | --- | --- |
| 数据库身份和位置 | `get_local_database_status` | `GET /v1/local_database` |
| 来源是否可用 | `get_local_sources` | `GET /v1/library/sources` |
| 加载进度与每端错误 | `get_local_index_status` | `GET /v1/library/index_status` |
| SQLite、JSON 或未扫描 | `get_local_library_storage_status` | `GET /v1/library/storage` |
| 上次扫描时间与数量 | `get_local_summary` | `GET /v1/library/summary?client=stable` |
| 批量判断是否有谱 | `query_local_beatmap_presence` | `POST /v1/library/beatmap_presence` |

例如，向已认证的独立服务提交 `{"client":"stable","ids":[42,43]}`，客户端应按每个 ID 的 `status` 决定下一步。

- `present` 表示已找到谱面。
- `missing` 表示有足够信息确认缺失，可以提供补齐选项。
- `unknown` 表示暂时无法判断。先检查游戏盘是否在线、索引是否完整，避免自动触发重复下载。

## 遇到错误怎么办

| 现象 | 建议操作 |
| --- | --- |
| `DATA_DIR_LOCK_FAILED` | 检查是否另有桌面版或 CLI 正在使用这个目录。嵌入式宿主还需释放克隆出的设置、收藏和数据库引用。保留锁文件，正常退出后再试。 |
| 旧数据库暂时找不到 | 接回原磁盘后重试。目录已经移动时选择重新定位，核对原数据库 UUID。 |
| `STATE_CONFIG_INVALID` 或 `LOCAL_SOURCE_CONFIG_INVALID` | 分别检查 `state.json` 和 `local-analysis/sources.json`。先保存损坏原件，再从已知有效的备份恢复。 |
| `CORE_STOPPING` | 宿主已开始退出，停止提交新操作。 |
| `CORE_SHUTDOWN_TIMEOUT` | 保持运行时可用，再次等待同一实例的 `shutdown()`，让正在收尾的任务完成。 |

## 怎样验证升级和回退

1. 完全退出旧版。按[备份清单](platform-architecture.md#备份与恢复边界)保存应用数据和外置数据库目录。只在隔离副本上演练，确认副本的配置不会指回生产库。
2. 记录旧版的数据库 UUID、来源、`scanned_at`、谱面数量，以及一张已存在和一张已缺失谱面的查询结果。
3. 用新版打开副本，等待目标端恢复。先核对上述字段，避免提前重扫掩盖恢复问题。检查音乐候选和生涯库能否读取。
4. 退出新版，再用旧版重开同一副本核对。如果需要还原数据，完全退出所有宿主，使用同一批冷备份恢复。

Windows 上已用旧版 `d9da4b0` 生成的合成 Stable 谱库做过这项演练。新版桌面命令、独立 HTTP 服务和回退后的旧版返回了相同的 UUID、完整摘要与谱面存在状态。[桌面回归测试](https://github.com/osuplusplus/OPP/blob/be285117577c79e20cd62585bcd9bdf679964581/src-tauri/src/state_tests.rs) 还会移除临时目录中的 JSON 快照，验证能否单靠 SQLite 恢复。日常使用请保留自己的快照。

核心已通过 [Windows 与 Ubuntu CI](https://github.com/L1rics06/opp-core/actions/runs/50738620375)。桌面版仍需单独验收 Linux、真实窗口交互、真实 lazer 数据和大规模谱库性能。其他模块的接入情况见[迁移进度](migration-progress.md)。
