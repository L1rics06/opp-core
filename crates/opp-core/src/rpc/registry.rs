//! op 注册表：元信息、分发与参数解析。

use std::{future::Future, sync::Arc};

use crate::error::CommandError;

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

type Handler<C> = Arc<dyn Fn(Arc<C>, serde_json::Value) -> OpFuture + Send + Sync>;

/// op 注册表：按名字登记与分发。
pub struct OpRegistry<C> {
    entries: Vec<(&'static OpMeta, Handler<C>)>,
}

impl<C: Send + Sync + 'static> OpRegistry<C> {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// 登记一个 op。`meta` 必须是 `'static`。名字重复时 panic（编程错误）。
    pub fn insert(
        &mut self,
        meta: &'static OpMeta,
        handler: impl Fn(Arc<C>, serde_json::Value) -> OpFuture + Send + Sync + 'static,
    ) {
        match self
            .entries
            .binary_search_by_key(&meta.name, |(existing, _)| existing.name)
        {
            Ok(_) => panic!("op `{}` 已登记", meta.name),
            Err(index) => self.entries.insert(index, (meta, Arc::new(handler))),
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries
            .binary_search_by_key(&name, |(existing, _)| existing.name)
            .is_ok()
    }

    pub fn get(&self, name: &str) -> Option<&'static OpMeta> {
        let index = self
            .entries
            .binary_search_by_key(&name, |(existing, _)| existing.name)
            .ok()?;
        Some(self.entries[index].0)
    }

    /// 按名字升序。
    pub fn metas(&self) -> impl Iterator<Item = &'static OpMeta> + '_ {
        self.entries
            .iter()
            .map(|(meta, _)| *meta)
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// 按名字升序。
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.metas().map(|meta| meta.name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 未知名字返回 `Err(CommandError::unknown_command(name))`。
    pub async fn dispatch(&self, core: Arc<C>, name: &str, args: serde_json::Value) -> OpResult {
        match self
            .entries
            .binary_search_by_key(&name, |(existing, _)| existing.name)
        {
            Ok(index) => (Arc::clone(&self.entries[index].1))(core, args).await,
            Err(_) => Err(CommandError::unknown_command(name)),
        }
    }
}

impl<C: Send + Sync + 'static> Default for OpRegistry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> std::fmt::Debug for OpRegistry<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpRegistry")
            .field("len", &self.entries.len())
            .finish()
    }
}

/// 把 op 的返回值编码为 JSON；编码失败得到 `SERIALIZATION_ERROR`。
pub fn encode_result<T: serde::Serialize>(result: crate::error::CommandResult<T>) -> OpResult {
    match result {
        Ok(value) => encode_value(value),
        Err(error) => Err(error),
    }
}

/// 非 `Result` 返回值的便捷编码。
pub fn encode_value<T: serde::Serialize>(value: T) -> OpResult {
    serde_json::to_value(value)
        .map_err(|error| CommandError::from_error("SERIALIZATION_ERROR", error))
}

/// 同步 op 的工作线程异常结束时转成 `OP_TASK_FAILED`，文案 `命令执行异常结束（{op}）`。
pub fn op_task_failed(op: &str, error: &tokio::task::JoinError) -> crate::error::CommandError {
    let _ = error;
    CommandError::new("OP_TASK_FAILED", format!("命令执行异常结束（{op}）"))
}

/// 按键从参数对象中取值，语义与 Tauri IPC 一致。
pub struct Args {
    op: &'static str,
    map: serde_json::Map<String, serde_json::Value>,
}

impl Args {
    /// `Null` 视为空对象；其他非对象值返回 `INVALID_ARGS`。
    pub fn parse(op: &'static str, value: serde_json::Value) -> crate::error::CommandResult<Self> {
        let map = match value {
            serde_json::Value::Null => serde_json::Map::new(),
            serde_json::Value::Object(map) => map,
            _ => return Err(CommandError::invalid_args(op, "参数必须是 JSON 对象")),
        };
        Ok(Self { op, map })
    }

    /// 键缺失与 `null` 等价：`Option<_>` 得到 `None`，其他类型报错。
    /// 反序列化失败返回 `INVALID_ARGS`，detail 为 "`{key}` 应为 {类型名}"，不得回显参数值。
    pub fn take<T: serde::de::DeserializeOwned>(
        &mut self,
        key: &str,
    ) -> crate::error::CommandResult<T> {
        let value = self.map.remove(key).unwrap_or(serde_json::Value::Null);
        serde_json::from_value(value).map_err(|_| {
            CommandError::invalid_args(
                self.op,
                format!("`{key}` 应为 {}", std::any::type_name::<T>()),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Args, OpMeta, OpRegistry, encode_result, encode_value, op_task_failed};
    use crate::error::CommandError;
    use std::sync::Arc;

    struct Ctx;

    #[test]
    fn args_parse_treats_null_as_empty_and_rejects_non_objects() {
        let mut null_args = Args::parse("probe", serde_json::Value::Null).unwrap();
        assert!(null_args.take::<Option<String>>("any").unwrap().is_none());

        let Err(error) = Args::parse("probe", serde_json::json!([1, 2])) else {
            panic!("非对象参数应被拒绝");
        };
        assert_eq!(error.code, "INVALID_ARGS");
    }

    #[test]
    fn take_maps_missing_and_null_to_none_for_option() {
        let mut args = Args::parse("probe", serde_json::json!({"present": null})).unwrap();
        assert!(args.take::<Option<String>>("present").unwrap().is_none());
        assert!(args.take::<Option<String>>("missing").unwrap().is_none());
    }

    #[test]
    fn take_rejects_missing_required_value() {
        let mut args = Args::parse("probe", serde_json::json!({})).unwrap();
        let error = args.take::<u32>("n").unwrap_err();
        assert_eq!(error.code, "INVALID_ARGS");
        assert!(error.message.contains("`n` 应为"));
    }

    #[test]
    fn take_error_message_does_not_echo_value() {
        let mut args = Args::parse("probe", serde_json::json!({"n": "s3cr3t-value"})).unwrap();
        let error = args.take::<u32>("n").unwrap_err();
        assert_eq!(error.code, "INVALID_ARGS");
        assert!(error.message.contains("`n` 应为"));
        assert!(!error.message.contains("s3cr3t-value"));
    }

    #[test]
    fn take_ignores_unknown_keys() {
        let mut args = Args::parse(
            "probe",
            serde_json::json!({"n": 7, "extra": true, "junk": "x"}),
        )
        .unwrap();
        assert_eq!(args.take::<u32>("n").unwrap(), 7);
    }

    #[tokio::test]
    async fn dispatch_returns_unknown_command_for_missing_name() {
        let registry = OpRegistry::<Ctx>::new();
        let error = registry
            .dispatch(Arc::new(Ctx), "missing", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert_eq!(error.code, "UNKNOWN_COMMAND");
    }

    #[tokio::test]
    async fn dispatch_invokes_handler_with_core_and_args() {
        static PROBE: OpMeta = OpMeta {
            name: "probe",
            args: &[],
        };
        let core: Arc<Ctx> = Arc::new(Ctx);
        let expected = Arc::clone(&core);
        let mut registry = OpRegistry::<Ctx>::new();
        registry.insert(&PROBE, move |core, args| {
            let expected = Arc::clone(&expected);
            Box::pin(async move {
                assert!(Arc::ptr_eq(&core, &expected), "core 必须原样传入处理器");
                assert_eq!(args, serde_json::json!({"a": 1}));
                Ok(serde_json::json!({"ok": true}))
            })
        });
        let result = registry
            .dispatch(Arc::clone(&core), "probe", serde_json::json!({"a": 1}))
            .await
            .unwrap();
        assert_eq!(result, serde_json::json!({"ok": true}));
    }

    #[test]
    fn metas_and_names_are_sorted_by_name() {
        static GAMMA: OpMeta = OpMeta {
            name: "gamma",
            args: &[],
        };
        static ALPHA: OpMeta = OpMeta {
            name: "alpha",
            args: &[],
        };
        static BETA: OpMeta = OpMeta {
            name: "beta",
            args: &[],
        };
        let mut registry = OpRegistry::<Ctx>::new();
        registry.insert(&GAMMA, |_, _| {
            Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
        });
        registry.insert(&ALPHA, |_, _| {
            Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
        });
        registry.insert(&BETA, |_, _| {
            Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
        });
        let names: Vec<&'static str> = registry.names().collect();
        assert_eq!(names, ["alpha", "beta", "gamma"]);
        let metas: Vec<&'static OpMeta> = registry.metas().collect();
        assert!(metas.iter().map(|meta| meta.name).eq(names.iter().copied()));
        assert!(registry.contains("alpha"));
        assert!(!registry.contains("delta"));
        assert_eq!(registry.get("beta").map(|meta| meta.name), Some("beta"));
        assert_eq!(registry.len(), 3);
    }

    #[test]
    #[should_panic]
    fn insert_panics_on_duplicate_name() {
        static DUP: OpMeta = OpMeta {
            name: "dup",
            args: &[],
        };
        let mut registry = OpRegistry::<Ctx>::new();
        registry.insert(&DUP, |_, _| {
            Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
        });
        registry.insert(&DUP, |_, _| {
            Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
        });
    }

    #[test]
    fn default_matches_new() {
        let default = OpRegistry::<Ctx>::default();
        let fresh = OpRegistry::<Ctx>::new();
        assert_eq!(default.len(), 0);
        assert_eq!(fresh.len(), 0);
        assert!(default.is_empty());
        assert!(fresh.is_empty());
    }

    #[test]
    fn encode_value_reports_serialization_error() {
        let ok = encode_value(42u32).unwrap();
        assert_eq!(ok, serde_json::json!(42));
        struct Unserializable;
        impl serde::Serialize for Unserializable {
            fn serialize<S>(&self, _: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                Err(serde::ser::Error::custom("无法编码为 JSON"))
            }
        }
        let error = encode_value(Unserializable).unwrap_err();
        assert_eq!(error.code, "SERIALIZATION_ERROR");
    }

    #[test]
    fn encode_result_passes_through_op_error() {
        let error =
            encode_result::<u32>(Err(CommandError::new("OP_FAILED", "业务失败"))).unwrap_err();
        assert_eq!(error.code, "OP_FAILED");
        assert_eq!(error.message, "业务失败");
        let ok = encode_result(Ok(7u32)).unwrap();
        assert_eq!(ok, serde_json::json!(7));
    }

    #[tokio::test]
    async fn op_task_failed_maps_join_error() {
        let join_error = tokio::task::spawn_blocking(|| panic!("boom"))
            .await
            .unwrap_err();
        assert!(join_error.is_panic());
        let error = op_task_failed("probe", &join_error);
        assert_eq!(error.code, "OP_TASK_FAILED");
        assert!(error.message.contains("probe"));
        assert!(!error.message.contains("boom"));
    }
}
