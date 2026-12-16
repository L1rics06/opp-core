//! 进程内事件总线：向订阅者广播 JSON 事件信封。

/// 一次事件广播的信封。
#[derive(Clone, Debug, serde::Serialize)]
pub struct EventEnvelope {
    pub name: String,
    /// 目标窗口标签；`None` 表示广播。序列化时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub payload: serde_json::Value,
}

/// 订阅事件。只能收到订阅之后发出的事件。
pub fn subscribe() -> tokio::sync::broadcast::Receiver<std::sync::Arc<EventEnvelope>> {
    todo!()
}

/// 向所有订阅者广播一个事件。载荷序列化失败时只记一条 warn 日志，不 panic、不投递。
pub fn emit<S: serde::Serialize + ?Sized>(event: &str, payload: &S) {
    let _ = (event, payload);
    todo!()
}

/// 同 `emit`，但信封带 `target`。
pub fn emit_to<S: serde::Serialize + ?Sized>(target: &str, event: &str, payload: &S) {
    let _ = (target, event, payload);
    todo!()
}
