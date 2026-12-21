//! WebSocket 事件推送。

use std::sync::Arc;

use axum::extract::ws::{Message as WsFrame, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::{Extension, extract::State};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;

use super::auth;

/// 推送到客户端的事件帧。
#[derive(Serialize)]
struct EventFrame<'a> {
    event: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    payload: &'a serde_json::Value,
}

/// WebSocket 事件通道：只由服务端推送。
///
/// 升级后的第一帧始终是 `{"auth":"ok"}`：配置了令牌时先做第一帧认证，未配置时直接发送。
pub async fn events_ws(
    ws: WebSocketUpgrade,
    State(core): State<Arc<crate::Core>>,
    Extension(token): Extension<Option<Arc<str>>>,
) -> Response {
    ws.on_upgrade(move |socket| async move {
        core.spawn_background(handle_upgrade(socket, token));
    })
}

async fn handle_upgrade(socket: WebSocket, token: Option<Arc<str>>) {
    let socket = match token {
        Some(token) => match auth::authenticate(socket, token).await {
            Some(socket) => socket,
            None => return,
        },
        None => send_auth_ok(socket).await,
    };
    handle_socket(socket).await;
}

async fn send_auth_ok(mut socket: WebSocket) -> WebSocket {
    let _ = socket.send(WsFrame::Text(auth::AUTH_OK_FRAME.into())).await;
    socket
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
    // 一条连接只有一个可取消的任务，关闭 Core 时不会留下事件转发器。
    let mut events = crate::events::subscribe();
    loop {
        let frame = tokio::select! {
            frame = incoming.next() => match frame {
                Some(Ok(WsFrame::Ping(payload))) => WsFrame::Pong(payload),
                Some(Ok(WsFrame::Close(_))) | Some(Err(_)) | None => break,
                _ => continue,
            },
            event = events.recv() => match event {
                Ok(envelope) => WsFrame::Text(frame_text(&envelope).into()),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    crate::log_warn!("server.events", "事件转发落后，已跳过 {skipped} 条事件");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        };
        if sink.send(frame).await.is_err() {
            break;
        }
    }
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

    use super::auth::AUTH_OK_FRAME;

    const TOKEN: &str = "events-token";

    type WsSocket = tokio_tungstenite::WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    async fn spawn_events_server(token: Option<&str>) -> (std::net::SocketAddr, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let server = match token {
            Some(token) => Server::with_token(core, Arc::from(token)),
            None => Server::new(core),
        };
        let router = server.router();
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

    /// 读取后续文本帧，直到出现 `{"auth":"ok"}`。
    async fn assert_auth_ok(socket: &mut WsSocket) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, socket.next())
                .await
                .expect("等待握手确认帧超时")
                .expect("连接已关闭")
                .unwrap();
            let ClientFrame::Text(text) = frame else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["auth"], "ok", "握手确认帧应是 {AUTH_OK_FRAME}");
            assert!(value.get("event").is_none());
            return;
        }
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

    /// 等待服务端关闭帧，返回关闭码；连接被直接断开时返回 `None`。
    async fn recv_close_code(socket: &mut WsSocket) -> Option<u16> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, socket.next())
                .await
                .expect("等待关闭帧超时");
            let Some(Ok(frame)) = frame else {
                return None;
            };
            if let ClientFrame::Close(close) = frame {
                return close.map(|frame| u16::from(frame.code));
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
    async fn shutdown_disconnects_existing_subscribers_and_rejects_new_calls() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(dir.path()).unwrap());
        let server = Server::with_token(Arc::clone(&core), Arc::from(TOKEN))
            .bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let address = server.local_addr();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = crate::runtime::spawn(server.serve(async move {
            let _ = rx.await;
        }));
        let mut socket = connect(address).await;
        socket
            .send(ClientFrame::Text(
                serde_json::json!({"auth":TOKEN}).to_string().into(),
            ))
            .await
            .unwrap();
        assert_auth_ok(&mut socket).await;
        core.shutdown().await.unwrap();
        recv_close_code(&mut socket).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{address}/v1/local_database");
        assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
        let response = client.get(&url).bearer_auth(TOKEN).send().await.unwrap();
        assert_eq!(response.status(), 503);
        assert_eq!(
            response.json::<serde_json::Value>().await.unwrap()["code"],
            "CORE_STOPPING"
        );
        tx.send(()).unwrap();
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn first_frame_without_token_is_auth_ok() {
        let (address, _dir) = spawn_events_server(None).await;
        let mut socket = connect(address).await;
        assert_auth_ok(&mut socket).await;
    }

    #[tokio::test]
    async fn delivers_bus_events() {
        let (address, _dir) = spawn_events_server(None).await;
        let mut socket = connect(address).await;
        assert_auth_ok(&mut socket).await;
        let name = "server.events.delivers_bus_events";
        let frame = emit_until_delivered(&mut socket, name, None).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["payload"]["n"], 1);
        assert!(frame.get("target").is_none());
    }

    #[tokio::test]
    async fn targeted_events_include_target() {
        let (address, _dir) = spawn_events_server(None).await;
        let mut socket = connect(address).await;
        assert_auth_ok(&mut socket).await;
        let name = "server.events.targeted_include_target";
        let frame = emit_until_delivered(&mut socket, name, Some("overlay")).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["target"], "overlay");
    }

    #[tokio::test]
    async fn ping_is_answered_and_client_messages_are_ignored() {
        let (address, _dir) = spawn_events_server(None).await;
        let mut socket = connect(address).await;
        assert_auth_ok(&mut socket).await;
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

    #[tokio::test]
    async fn token_handshake_grants_access() {
        let (address, _dir) = spawn_events_server(Some(TOKEN)).await;
        // 升级请求本身不携带 Authorization 头，认证靠第一帧。
        let mut socket = connect(address).await;
        socket
            .send(ClientFrame::Text(
                serde_json::json!({ "auth": TOKEN }).to_string().into(),
            ))
            .await
            .unwrap();
        assert_auth_ok(&mut socket).await;
        let name = "server.events.token_handshake_grants_access";
        let frame = emit_until_delivered(&mut socket, name, None).await;
        assert_eq!(frame["event"], name);
        assert_eq!(frame["payload"]["n"], 1);
    }

    #[tokio::test]
    async fn wrong_token_closes_connection_without_events() {
        let (address, _dir) = spawn_events_server(Some(TOKEN)).await;
        let mut socket = connect(address).await;
        socket
            .send(ClientFrame::Text(
                serde_json::json!({ "auth": "wrong-token" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        assert_eq!(recv_close_code(&mut socket).await, Some(4003));
        // 关闭之后即使总线发出事件，也收不到任何帧。
        crate::events::emit(
            "server.events.after_wrong_token",
            &serde_json::json!({ "n": 1 }),
        );
        let next = tokio::time::timeout(Duration::from_millis(600), socket.next()).await;
        match next {
            Ok(None) => {}
            Ok(Some(Ok(ClientFrame::Close(_)))) => {}
            Ok(Some(Ok(frame))) => panic!("关闭后不应再收到帧：{frame:?}"),
            Ok(Some(Err(_))) => {}
            Err(_) => panic!("连接应在握手失败后关闭"),
        }
    }
}
