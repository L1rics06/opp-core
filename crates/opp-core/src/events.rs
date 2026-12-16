//! 进程内事件总线：向订阅者广播 JSON 事件信封。

use std::sync::{Arc, OnceLock};
use tokio::sync::broadcast;

/// 一次事件广播的信封。
#[derive(Clone, Debug, serde::Serialize)]
pub struct EventEnvelope {
    pub name: String,
    /// 目标窗口标签；`None` 表示广播。序列化时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub payload: serde_json::Value,
}

const CHANNEL_CAPACITY: usize = 4096;

static SENDER: OnceLock<broadcast::Sender<Arc<EventEnvelope>>> = OnceLock::new();

fn sender() -> &'static broadcast::Sender<Arc<EventEnvelope>> {
    SENDER.get_or_init(|| broadcast::channel(CHANNEL_CAPACITY).0)
}

/// 订阅事件。只能收到订阅之后发出的事件。
pub fn subscribe() -> broadcast::Receiver<Arc<EventEnvelope>> {
    sender().subscribe()
}

/// 向所有订阅者广播一个事件。载荷序列化失败时只记一条 warn 日志，不 panic、不投递。
pub fn emit<S: serde::Serialize + ?Sized>(event: &str, payload: &S) {
    dispatch(None, event, payload);
}

/// 同 `emit`，但信封带 `target`。
pub fn emit_to<S: serde::Serialize + ?Sized>(target: &str, event: &str, payload: &S) {
    dispatch(Some(target.to_string()), event, payload);
}

fn dispatch<S: serde::Serialize + ?Sized>(target: Option<String>, event: &str, payload: &S) {
    let Ok(encoded) = serde_json::to_value(payload) else {
        crate::log_warn!("events", "事件载荷序列化失败，已丢弃: {event}");
        return;
    };
    let _ = sender().send(Arc::new(EventEnvelope {
        name: event.to_string(),
        target,
        payload: encoded,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::TryRecvError;

    const RECEIVED: &str = "events.test.subscriber_receives";
    const AFTER_SUBSCRIBE: &str = "events.test.after_subscribe";
    const TARGETED: &str = "events.test.with_target";
    const UNENCODABLE: &str = "events.test.unserializable";

    struct Unserializable;

    impl serde::Serialize for Unserializable {
        fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("该类型无法序列化"))
        }
    }

    #[test]
    fn subscriber_receives_emitted_event() {
        let mut receiver = subscribe();
        emit(RECEIVED, &serde_json::json!({ "value": 7 }));
        loop {
            match receiver.try_recv() {
                Ok(envelope) if envelope.name == RECEIVED => {
                    assert_eq!(envelope.target, None);
                    assert_eq!(envelope.payload["value"], 7);
                    return;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => panic!("未收到事件 {RECEIVED}"),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => panic!("事件总线已关闭"),
            }
        }
    }

    #[test]
    fn subscriber_created_after_emit_receives_nothing() {
        emit(AFTER_SUBSCRIBE, &serde_json::json!({ "late": true }));
        let mut receiver = subscribe();
        loop {
            match receiver.try_recv() {
                Ok(envelope) => assert_ne!(envelope.name, AFTER_SUBSCRIBE),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => panic!("事件总线已关闭"),
            }
        }
    }

    #[test]
    fn emit_to_preserves_target() {
        let mut receiver = subscribe();
        emit_to("main", TARGETED, &serde_json::json!({ "route": true }));
        loop {
            match receiver.try_recv() {
                Ok(envelope) if envelope.name == TARGETED => {
                    assert_eq!(envelope.target.as_deref(), Some("main"));
                    assert_eq!(envelope.payload["route"], true);
                    return;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => panic!("未收到事件 {TARGETED}"),
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => panic!("事件总线已关闭"),
            }
        }
    }

    #[test]
    fn unserializable_payload_is_dropped_without_panic() {
        let mut receiver = subscribe();
        emit(UNENCODABLE, &Unserializable);
        loop {
            match receiver.try_recv() {
                Ok(envelope) => assert_ne!(envelope.name, UNENCODABLE),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Closed) => panic!("事件总线已关闭"),
            }
        }
    }

    #[test]
    fn envelope_serialization_omits_absent_target() {
        let plain = EventEnvelope {
            name: "events.test.shape".to_string(),
            target: None,
            payload: serde_json::json!({ "compact": true }),
        };
        let value = serde_json::to_value(&plain).expect("信封可序列化");
        assert!(value.get("target").is_none());
        assert_eq!(value["name"], "events.test.shape");

        let targeted = EventEnvelope {
            name: "events.test.shape".to_string(),
            target: Some("overlay".to_string()),
            payload: serde_json::json!({ "compact": true }),
        };
        let value = serde_json::to_value(&targeted).expect("信封可序列化");
        assert_eq!(value["target"], "overlay");
    }
}
