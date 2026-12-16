//! op 注册表：元信息、分发与参数解析。

use std::future::Future;

/// op 分发的统一返回值。
pub type OpResult = crate::error::CommandResult<serde_json::Value>;

/// 注册表条目返回的装箱 Future。
pub type OpFuture = std::pin::Pin<Box<dyn Future<Output = OpResult> + Send + 'static>>;

/// 单个参数的线上元信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArgMeta {
    /// 线上的参数名（小驼峰）。
    pub key: &'static str,
    /// 类型是否为 `Option<_>`。
    pub optional: bool,
}

/// 单个 op 的线上元信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpMeta {
    pub name: &'static str,
    pub args: &'static [ArgMeta],
}

/// op 注册表：按名字登记与分发。
pub struct OpRegistry<C> {
    // Phase 0 骨架：真实字段由实现阶段填充，先以 PhantomData 占住类型参数。
    _entries: std::marker::PhantomData<C>,
}

impl<C: Send + Sync + 'static> OpRegistry<C> {
    pub const fn new() -> Self {
        todo!()
    }

    /// 登记一个 op。`meta` 必须是 `'static`。名字重复时 panic（编程错误）。
    pub fn insert(
        &mut self,
        meta: &'static OpMeta,
        handler: impl Fn(std::sync::Arc<C>, serde_json::Value) -> OpFuture + Send + Sync + 'static,
    ) {
        let _ = (meta, handler);
        todo!()
    }

    pub fn contains(&self, name: &str) -> bool {
        let _ = name;
        todo!()
    }

    pub fn get(&self, name: &str) -> Option<&'static OpMeta> {
        let _ = name;
        todo!()
    }

    /// 按名字升序。
    pub fn metas(&self) -> impl Iterator<Item = &'static OpMeta> + '_ {
        // Phase 0 骨架：注册表尚无条目；`impl Iterator` 无法以 `todo!()` 作为函数体。
        std::iter::empty()
    }

    /// 按名字升序。
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        // Phase 0 骨架：注册表尚无条目；`impl Iterator` 无法以 `todo!()` 作为函数体。
        std::iter::empty()
    }

    pub fn len(&self) -> usize {
        todo!()
    }

    pub fn is_empty(&self) -> bool {
        todo!()
    }

    /// 未知名字返回 `Err(CommandError::unknown_command(name))`。
    pub async fn dispatch(
        &self,
        core: std::sync::Arc<C>,
        name: &str,
        args: serde_json::Value,
    ) -> OpResult {
        let _ = (core, name, args);
        todo!()
    }
}

impl<C: Send + Sync + 'static> Default for OpRegistry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> std::fmt::Debug for OpRegistry<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpRegistry").finish()
    }
}

/// 把 op 的返回值编码为 JSON；编码失败得到 `SERIALIZATION_ERROR`。
pub fn encode_result<T: serde::Serialize>(result: crate::error::CommandResult<T>) -> OpResult {
    let _ = result;
    todo!()
}

/// 非 `Result` 返回值的便捷编码。
pub fn encode_value<T: serde::Serialize>(value: T) -> OpResult {
    let _ = value;
    todo!()
}

/// 同步 op 的工作线程异常结束时转成 `OP_TASK_FAILED`，文案 `命令执行异常结束（{op}）`。
pub fn op_task_failed(op: &str, error: &tokio::task::JoinError) -> crate::error::CommandError {
    let _ = (op, error);
    todo!()
}

/// 按键从参数对象中取值，语义与 Tauri IPC 一致。
pub struct Args {
    // Phase 0 骨架：真实字段由实现阶段填充。
    _value: std::marker::PhantomData<()>,
}

impl Args {
    /// `Null` 视为空对象；其他非对象值返回 `INVALID_ARGS`。
    pub fn parse(op: &'static str, value: serde_json::Value) -> crate::error::CommandResult<Self> {
        let _ = (op, value);
        todo!()
    }

    /// 键缺失与 `null` 等价：`Option<_>` 得到 `None`，其他类型报错。
    /// 反序列化失败返回 `INVALID_ARGS`，detail 为 "`{key}` 应为 {类型名}"，不得回显参数值。
    pub fn take<T: serde::de::DeserializeOwned>(
        &mut self,
        key: &str,
    ) -> crate::error::CommandResult<T> {
        let _ = key;
        let _ = self;
        todo!()
    }
}
