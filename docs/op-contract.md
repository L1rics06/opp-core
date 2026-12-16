# opp-core 接口规格（Phase 0）

本文是 Phase 0 的实现契约。各模块的公开签名、错误码与线上格式必须与本文一致；实现细节由各文件自行决定。
背景见 OPP 仓库中的拆分方案；本文只规定"做成什么样"。

## 0. 通用约定

- 仓库根 `Cargo.toml` 是 workspace，成员为 `crates/opp-core`（库，包名 `opp-core`，库名 `opp_core`）与 `crates/opp-core-macros`（过程宏）。
- **任何情况下不得引入 `tauri` 或其他 UI 工具包依赖。**
- 面向用户的文案用中文；标识符、日志 target、错误码用英文。
- `cargo fmt` 使用默认配置。

Phase 0 新增的错误码：

| 错误码 | 含义 |
|---|---|
| `INVALID_ARGS` | 参数不是 JSON 对象，或某个参数缺失/类型不符 |
| `UNKNOWN_COMMAND` | 调用了未登记的 op |
| `OP_TASK_FAILED` | 同步 op 的工作线程异常结束 |
| `SERIALIZATION_ERROR` | op 的返回值无法编码为 JSON |

## 1. `error.rs`

从 OPP 的 `src-tauri/src/error.rs` 原样搬入，只做两处改动：

1. 删除 `impl From<tauri::Error> for CommandError`。
2. 新增两个构造函数，紧接在 `CommandError::network` 之后：

```rust
/// op 的参数无法按声明反序列化；`detail` 只描述字段，不回显参数值。
#[track_caller]
pub fn invalid_args(op: &str, detail: impl std::fmt::Display) -> Self;

/// 调用了未登记的 op。
#[track_caller]
pub fn unknown_command(name: &str) -> Self;
```

文案分别为 `参数错误（{op}）：{detail}` 与 `未知命令：{name}`。其余内容（字段、序列化属性、现有构造函数、单测）逐字节保持不变。

## 2. `events`：事件总线

```rust
pub struct EventEnvelope {
    pub name: String,
    /// 目标窗口标签；`None` 表示广播。序列化时省略。
    pub target: Option<String>,
    pub payload: serde_json::Value,
}

/// 订阅事件。只能收到订阅之后发出的事件。
pub fn subscribe() -> tokio::sync::broadcast::Receiver<std::sync::Arc<EventEnvelope>>;
/// 向所有订阅者广播一个事件。载荷序列化失败时只记一条 warn 日志，不 panic、不投递。
pub fn emit<S: serde::Serialize + ?Sized>(event: &str, payload: &S);
/// 同 `emit`，但信封带 `target`。
pub fn emit_to<S: serde::Serialize + ?Sized>(target: &str, event: &str, payload: &S);
```

- 进程内全局单例，`OnceLock<broadcast::Sender<Arc<EventEnvelope>>>`，首次使用时创建，容量 4096。
- `EventEnvelope` 派生 `Clone, Debug, Serialize`，`target` 带 `#[serde(skip_serializing_if = "Option::is_none")]`。
- 序列化失败的日志用 `crate::log_warn!`，target 为 `"events"`。
- 库根重导出：`pub use events::{emit, emit_to};`。
- 慢订阅者由订阅方自己处理 `RecvError::Lagged`，总线一侧不处理。

## 3. `runtime`：全局执行器

```rust
/// 安装宿主提供的运行时句柄。必须在第一次使用之前调用；之后的调用只记一条 warn 日志。
pub fn install(handle: tokio::runtime::Handle);
/// 宿主是否已安装句柄。
pub fn is_installed() -> bool;
/// 当前生效的句柄：宿主安装的，或 core 自建的多线程运行时。
pub fn handle() -> &'static tokio::runtime::Handle;
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where F: Future + Send + 'static, F::Output: Send + 'static;
pub fn spawn_blocking<F, R>(func: F) -> tokio::task::JoinHandle<R>
where F: FnOnce() -> R + Send + 'static, R: Send + 'static;
```

- 未安装时惰性创建私有运行时：`new_multi_thread().enable_all()`，线程名 `opp-core`。运行时对象存进静态，进程存活期间不丢弃。
- `spawn` / `spawn_blocking` 一律经 `handle()`，不调用 `tokio::spawn`（后者绑定当前线程的运行时）。

## 4. `hooks`：宿主钩子

```rust
pub trait HostHooks: Send + Sync + 'static {
    /// 游戏进程启动或退出。
    fn on_game_status(&self, _running: bool) {}
    /// 把主界面窗口恢复到前台（例如从迷你播放器切回）。
    fn restore_main_window(&self) {}
    /// 是否有可见的宿主窗口。无宿主时为 `true`。
    fn any_window_visible(&self) -> bool { true }
}

pub fn install(hooks: std::sync::Arc<dyn HostHooks>);   // 首次生效，之后的调用只记 warn 日志
pub fn get() -> &'static std::sync::Arc<dyn HostHooks>; // 未安装时返回空实现
```

Phase 0 只需要以上三个方法。后续阶段会加 `on_settings_changed` 与实时预览表面相关方法，届时再扩展。

实现注记："已安装的钩子"与"默认空实现"各用一个 `OnceLock` 保存。不要让 `get()` 往安装用的那个 `OnceLock` 里放默认值，否则之后 `install` 会被抢先占位而失效。

## 5. `core.rs`：`Core` 占位

```rust
/// 后端服务容器。Phase 0 为空壳，后续阶段逐步加入各 feature 的服务字段。
pub struct Core;
```

## 6. `rpc`：op 注册表

```rust
/// op 分发的统一返回值。
pub type OpResult = crate::error::CommandResult<serde_json::Value>;
/// 注册表条目返回的装箱 Future。
pub type OpFuture = std::pin::Pin<Box<dyn Future<Output = OpResult> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArgMeta {
    /// 线上的参数名（小驼峰）。
    pub key: &'static str,
    /// 类型是否为 `Option<_>`。
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpMeta {
    pub name: &'static str,
    pub args: &'static [ArgMeta],
}

pub struct OpRegistry<C> { /* 内部字段自定 */ }

impl<C: Send + Sync + 'static> OpRegistry<C> {
    pub const fn new() -> Self;
    /// 登记一个 op。`meta` 必须是 `'static`。名字重复时 panic（编程错误）。
    pub fn insert(&mut self, meta: &'static OpMeta,
        handler: impl Fn(std::sync::Arc<C>, serde_json::Value) -> OpFuture + Send + Sync + 'static);
    pub fn contains(&self, name: &str) -> bool;
    pub fn get(&self, name: &str) -> Option<&'static OpMeta>;
    /// 按名字升序。
    pub fn metas(&self) -> impl Iterator<Item = &'static OpMeta> + '_;
    /// 按名字升序。
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    /// 未知名字返回 `Err(CommandError::unknown_command(name))`。
    pub async fn dispatch(&self, core: std::sync::Arc<C>, name: &str, args: serde_json::Value) -> OpResult;
}
// 另有 Default 与 Debug（只打印条目数）。

/// 把 op 的返回值编码为 JSON；编码失败得到 `SERIALIZATION_ERROR`。
pub fn encode_result<T: serde::Serialize>(result: crate::error::CommandResult<T>) -> OpResult;
// 编码用 `serde_json::to_value`：与 Tauri 一致，非有限浮点数会静默变成 `null`，只有序列化器报错才算失败。
/// 非 `Result` 返回值的便捷编码。
pub fn encode_value<T: serde::Serialize>(value: T) -> OpResult;
/// 同步 op 的工作线程异常结束时转成 `OP_TASK_FAILED`，文案 `命令执行异常结束（{op}）`。
pub fn op_task_failed(op: &str, error: &tokio::task::JoinError) -> crate::error::CommandError;

/// 按键从参数对象中取值，语义与 Tauri IPC 一致。
pub struct Args { /* 内部字段自定 */ }
impl Args {
    /// `Null` 视为空对象；其他非对象值返回 `INVALID_ARGS`。
    pub fn parse(op: &'static str, value: serde_json::Value) -> crate::error::CommandResult<Self>;
    /// 键缺失与 `null` 等价：`Option<_>` 得到 `None`，其他类型报错。
    /// 反序列化失败返回 `INVALID_ARGS`，detail 为 "`{key}` 应为 {类型名}"，不得回显参数值。
    pub fn take<T: serde::de::DeserializeOwned>(&mut self, key: &str) -> crate::error::CommandResult<T>;
}
```

`rpc/mod.rs` 重导出以上全部类型与函数。

注册表内部用**按名字升序的 `Vec`** 保存条目（`(&'static OpMeta, 处理器)`）：这样 `new()` 可以是 `const fn`，`metas()` 天然有序，查找用二分；`insert` 时发现重名就 panic。

## 7. `ops`：进程内注册表

```rust
// crates/opp-core/src/ops.rs
/// 全部已登记 op 的注册表，进程内惰性构建一次。
pub fn registry() -> &'static crate::rpc::OpRegistry<crate::Core>;
/// 便捷分发。
pub async fn dispatch(core: std::sync::Arc<crate::Core>, name: &str, args: serde_json::Value)
    -> crate::rpc::OpResult;
```

`build()` 目前只做一件事：在 `cfg(test)` 下调用 `crate::op_macro_tests::register_ops(&mut registry)`，登记 op 宏的测试 op。后续阶段各 feature 模块的 `register_ops` 会在这里被调用。

## 8. `#[opp_core::op]` 与 `register_ops!`

两者都在 `crates/opp-core-macros` 里，由 `opp-core` 以 `pub use opp_core_macros::{op, register_ops};` 重导出。

展开代码里对库内类型一律写全路径 `::opp_core::…`。为了让这个路径在 opp-core 库自身内部也能解析，`crates/opp-core/src/lib.rs` 里有一行 `extern crate self as opp_core;`（不要删除）。宏不得通过读环境变量等方式判断"当前在哪个 crate"。

### 8.1 `#[opp_core::op]`

写在普通函数上。要求：

- 函数必须可见（`pub` 或 `pub(crate)`），不是 `const` / `unsafe` / `extern` / 泛型，没有 `self` 参数；可以带 `async`。
- 第一个参数必须是 `core: &Ctx`（引用类型），`Ctx` 是上下文类型，目前恒为 `Core`。
- 其余参数必须是普通标识符绑定（允许 `mut`，不允许 `&` / `ref` 模式）。
- 返回类型三选一：`CommandResult<T>`、`Result<T, E>`（取第一个类型参数为 `T`）、或任意其他类型 `T`（含省略返回类型，视为 `()`）。
- `#[cfg(...)]`、`#[allow(...)]` 等其他属性必须写在 `#[opp_core::op]` **之前**；宏输入里出现 `cfg` 属性时报编译错误。

参数名的线上键：`heck::ToLowerCamelCase`（`ident.unraw().to_string().to_lower_camel_case()`），与 `tauri-macros` 同一算法。`optional` 当参数类型为 `Option<_>`（路径最后一段为 `Option`，带一个类型参数）时为 `true`。

宏输出三部分：原函数（连同其余属性与文档）、登记函数、单测模块。以

```rust
#[opp_core::op]
pub async fn set_local_source(core: &Core, client: LocalClient, path: Option<String>)
    -> CommandResult<LocalSourceStatus> { /* 原样 */ }
```

为例，输出为：

```rust
pub async fn set_local_source(core: &Core, client: LocalClient, path: Option<String>)
    -> CommandResult<LocalSourceStatus> { /* 原样 */ }

#[doc(hidden)]
#[allow(non_snake_case)]
pub(crate) fn __register_op_set_local_sources(
    __registry: &mut ::opp_core::rpc::OpRegistry<Core>,
) {
    const __META: ::opp_core::rpc::OpMeta = ::opp_core::rpc::OpMeta {
        name: "set_local_source",
        args: &[
            ::opp_core::rpc::ArgMeta { key: "client", optional: false },
            ::opp_core::rpc::ArgMeta { key: "path", optional: true },
        ],
    };
    __registry.insert(
        &__META,
        |__core: ::std::sync::Arc<Core>, __args: ::serde_json::Value| -> ::opp_core::rpc::OpFuture {
            ::std::boxed::Box::pin(async move {
                let mut __args = ::opp_core::rpc::Args::parse("set_local_source", __args)?;
                let client: LocalClient = __args.take("client")?;
                let path: Option<String> = __args.take("path")?;
                ::opp_core::rpc::encode_result(set_local_source(&__core, client, path).await)
            })
        },
    );
}

#[cfg(test)]
mod __op_test_set_local_source {
    #[test]
    fn is_registered_in_ops_registry() {
        assert!(
            crate::ops::registry().contains("set_local_source"),
            "op `set_local_source` 未登记：请把函数名加入所在模块的 `register_ops!` 列表"
        );
    }
}
```

同步函数不直接调用，而是放进 `runtime::spawn_blocking`，再用 `match` 处理 `JoinError`：

```rust
let __outcome = ::opp_core::runtime::spawn_blocking(move || get_local_index_status(&__core));
match __outcome.await {
    Ok(__value) => ::opp_core::rpc::encode_result(__value),     // Result 返回类型
    // 非 Result 返回类型改用 ::opp_core::rpc::encode_value(__value)
    Err(__error) => Err(::opp_core::rpc::op_task_failed("get_local_index_status", &__error)),
}
```

每个参数先生成为局部绑定（`let <参数名>: <类型> = __args.take("<键>")?;`），再按原顺序传入函数。调用处只传参数名（不带 `mut`）；也就是说带 `mut` 的参数必须能正常展开。生成的单测模块里用 `::opp_core::ops::registry()`。

输入不合法时用 `syn::Error::spanned_tokens().to_compile_error()` 报错，不要 panic。

### 8.2 `register_ops!`

```rust
opp_core::register_ops![echo_async, sync_op];
```

展开为

```rust
#[doc(hidden)]
pub(crate) fn register_ops(__registry: &mut ::opp_core::rpc::OpRegistry<::opp_core::Core>) {
    __register_op_echo_async(__registry);
    __register_op_sync_op(__registry);
}
```

允许空列表（得到空函数）与尾随逗号。输入只接受标识符，否则编译错误。

## 9. `rpc::server`（cargo feature `server`，非默认）

```rust
pub struct Server<C> { /* 内部字段自定 */ }
impl<C: Send + Sync + 'static> Server<C> {
    pub fn new(core: std::sync::Arc<C>, registry: std::sync::Arc<OpRegistry<C>>) -> Self;
    /// 路由表，可配合 `tower::ServiceExt::oneshot` 做单测。
    pub fn router(&self) -> axum::Router;
    /// 绑定并服务到 `shutdown` 完成（优雅关闭）。
    pub async fn run(self, bind: std::net::SocketAddr,
        shutdown: impl Future<Output = ()> + Send + 'static) -> std::io::Result<()>;
}
```

**鉴权、Origin/Host 校验与数据目录锁在后续阶段加入。在它们加入之前，不得有任何二进制绑定并对外提供这个服务。**

路由：

| 路由 | 行为 |
|---|---|
| `POST /rpc` | 请求体必须是一个 JSON-RPC 2.0 请求对象，`Content-Type: application/json`；其他类型返回 415 |
| `GET /ws` | WebSocket 升级 |
| `GET /healthz` | `200`，正文 `ok` |
| `GET /v1/ops` | JSON 数组，元素为 `{"name":..,"args":[{"key":..,"optional":..}]}`，按名字升序 |

JSON-RPC 约定：

- 请求：`{"jsonrpc":"2.0","id":<任意>,"method":"<op 名>","params":{<具名参数>}}`。`jsonrpc` 可省略；出现且不等于 `"2.0"` 时按无效请求处理。`params` 可省略或为 `null`，否则必须是对象（数组按无效参数处理）。不支持批量请求。
- 成功：`{"jsonrpc":"2.0","id":<原样>,"result":<op 返回值的 JSON>}`，HTTP 200。
- 失败：`{"jsonrpc":"2.0","id":<原样>,"error":{"code":<数字>,"message":<文案>,"data":<CommandError 的 JSON>}}`，HTTP 200。`id` 缺失时回 `null`。
- 错误码：解析失败 `-32700`；无效请求 `-32600`；未知 op `-32601`（data 为 `UNKNOWN_COMMAND`）；参数错误 `-32602`（data 为 `INVALID_ARGS`）；其余 op 错误 `-32000`（data 为该 `CommandError`）。前两种的 `data` 省略。`message` 取 data 的文案，没有 data 时用英文说明。
- 没有 `id` 的请求是通知：正常执行，但不回响应（HTTP 返回 204 空正文）。结构不合法的请求（解析失败、缺 `method` 等）无法判断是不是通知，一律回 `id` 为 `null` 的错误响应。

WebSocket 约定：

- 客户端发来的文本帧与 HTTP 请求体同格式，响应帧与 HTTP 响应体同格式。不同请求的响应可以乱序，靠 `id` 对应；一个连接内的请求并发处理。
- 事件推送帧：`{"jsonrpc":"2.0","method":"event","params":{"event":<名字>,"target":<可选>,"payload":<载荷>}}`，`target` 为 `None` 时省略。连接建立后订阅 `events::subscribe()`，连接断开时停止转发。
- 二进制帧与无法解析的文本帧：回一个 `-32700` 响应（`id` 为 `null`）后继续，不断开连接。

## 10. 测试清单

| 模块 | 必须覆盖 |
|---|---|
| `events` | 订阅先于发送才能收到；`emit_to` 保留 `target`；载荷无法序列化（用 `serialize` 直接报错的自定义类型，或非字符串键的 map）时不 panic 且不投递；信封 JSON 形状（`target` 为 `None` 时省略） |
| `runtime` | `spawn` 与 `spawn_blocking` 能取回结果；`spawn_blocking` 不在调用线程执行 |
| `runtime`（独立集成测试文件） | 先 `install` 再取 `handle()`，句柄相同；再次 `install` 不生效 |
| `hooks` | 默认 `any_window_visible()` 为 `true`；安装后回调到达自定义实现；重复安装不生效 |
| `rpc::registry` | `Args` 对 `Null`、非对象、缺失键、`null`、类型不符的处理；错误文案不含参数值；`dispatch` 对未知名字返回 `UNKNOWN_COMMAND`；`metas()` / `names()` 升序；`encode_value` 编码失败得到 `SERIALIZATION_ERROR`（用 `serialize` 直接报错的自定义类型） |
| `#[opp_core::op]` | 小驼峰键（`time_ms` → `timeMs`）；`Option` 参数缺失与 `null` 均为 `None`；必填参数缺失报 `INVALID_ARGS`；多余键被忽略；`Null` 参数可用于无参 op；同步 op 不在调用线程执行；同步 op panic 得到 `OP_TASK_FAILED`；三种返回类型；名字即命令名；`metas()` 的参数信息正确；四个测试 op 都出现在 `registry().names()` 中 |
| `rpc::server` | HTTP：成功、op 错误、未知 op、参数错误、解析失败、非 JSON 类型的 415；`/healthz`；`/v1/ops` 的形状与顺序。WS：请求响应往返；总线事件以通知帧到达；慢请求不阻塞后续请求且 `id` 对应 |

op 宏的测试 op 定义在 `crates/opp-core/src/op_macro_tests.rs`（仅 `cfg(test)` 下是模块），由 `ops::build()` 通过该模块里 `register_ops!` 生成的 `register_ops` 登记。

## 11. 质量门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

CI 在 `windows-latest` 与 `ubuntu-22.04` 上运行以上三条。
