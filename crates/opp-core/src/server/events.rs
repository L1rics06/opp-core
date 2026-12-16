//! WebSocket 事件推送。

use axum::extract::ws::{Message as WsFrame, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;

/// 推送到客户端的事件帧。
#[derive(Serialize)]
struct EventFrame<'a> {
    event: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    payload: &'a serde_json::Value,
}

/// WebSocket 事件通道：只由服务端推送。
pub async fn events_ws(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(handle_socket)
}

fn frame_text(envelope: &crate::events::EventEnvelope) -> String {
    serde_json::to_string(&EventFrame {
        event: &envelope.name,
        target: envelope.target.as_deref(),
        payload: &envelope.payload,
    })
    .expect("事件帧可序列化")
}

async fn handle_socket(socket: WebSocket) {
    let (mut sink, mut incoming) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<WsFrame>(256);
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if sink.send(frame).await.is_err() {
                break;
            }
        }
    });
    let forwarder_tx = tx.clone();
    let forwarder = tokio::spawn(async move {
        let mut events = crate::events::subscribe();
        loop {
            match events.recv().await {
                Ok(envelope) => {
                    if forwarder_tx
                        .send(WsFrame::Text(frame_text(&envelope).into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    crate::log_warn!("server.events", "事件转发落后，已跳过 {skipped} 条事件");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    while let Some(frame) = incoming.next().await {
        match frame {
            Ok(WsFrame::Ping(payload)) => {
                if tx.send(WsFrame::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Ok(WsFrame::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    forwarder.abort();
    writer.abort();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::MaybeTlsStream;
    use tokio_tungstenite::tungstenite::Message as ClientFrame;

    use crate::Core;
    use crate::server::Server;

    type WsSocket = tokio_tungstenite::WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    async fn spawn_events_server() -> (std::net::SocketAddr, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let router = Server::new(core).router();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (address, dir)
    }

    async fn connect(address: std::net::SocketAddr) -> WsSocket {
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/v1/events"))
            .await
            .unwrap();
        socket
    }

    async fn recv_event_frame(socket: &mut WsSocket, event: &str) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, socket.next())
                .await
                .expect("等待事件帧超时")
                .expect("连接已关闭")
                .unwrap();
            let ClientFrame::Text(text) = frame else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            if value["event"] == event {
                return value;
            }
        }
    }

    async fn recv_pong(socket: &mut WsSocket) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, socket.next())
                .await
                .expect("等待 Pong 超时")
                .expect("连接已关闭")
                .unwrap();
            if matches!(frame, ClientFrame::Pong(_)) {
                return;
            }
        }
    }

    async fn emit_until_delivered(
        socket: &mut WsSocket,
        name: &str,
        target: Option<&str>,
    ) -> serde_json::Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match target {
                Some(target) => {
                    crate::events::emit_to(target, name, &serde_json::json!({ "n": 1 }));
                }
                None => {
                    crate::events::emit(name, &serde_json::json!({ "n": 1 }));
                }
            }
            match tokio::time::timeout(Duration::from_millis(400), recv_event_frame(socket, name))
                .await
            {
                Ok(frame) => return frame,
                Err(_) if std::time::Instant::now() < deadline => continue,
                Err(_) => panic!("未收到事件帧 {name}"),
            }
        }
    }

    #[tokio::test]
    async fn delivers_bus_events() {
        let (address, _dir) = spawn_events_server().await;
        let mut socket = connect(address).await;
        let name = "server.events.delivers_bus_events";
        let frame = emit_until_delivered(&mut socket, name, None).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["payload"]["n"], 1);
        assert!(frame.get("target").is_none());
    }

    #[tokio::test]
    async fn targeted_events_include_target() {
        let (address, _dir) = spawn_events_server().await;
        let mut socket = connect(address).await;
        let name = "server.events.targeted_include_target";
        let frame = emit_until_delivered(&mut socket, name, Some("overlay")).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["target"], "overlay");
    }

    #[tokio::test]
    async fn ping_is_answered_and_client_messages_are_ignored() {
        let (address, _dir) = spawn_events_server().await;
        let mut socket = connect(address).await;
        socket.send(ClientFrame::Ping("opp".into())).await.unwrap();
        recv_pong(&mut socket).await;
        socket
            .send(ClientFrame::Text("ignored".into()))
            .await
            .unwrap();
        let name = "server.events.after_ping";
        let frame = emit_until_delivered(&mut socket, name, None).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["payload"]["n"], 1);
    }
}
