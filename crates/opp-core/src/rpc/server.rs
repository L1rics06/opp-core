//! 本地 JSON-RPC 服务（cargo feature `server`）。
//
// **鉴权、Origin/Host 校验与数据目录锁在后续阶段加入。在它们加入之前，不得有任何二进制绑定并对外提供这个服务。**

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::State;
use axum::extract::ws::{Message as WsFrame, WebSocket, WebSocketUpgrade};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;

use crate::rpc::OpRegistry;

struct Shared<C> {
    core: Arc<C>,
    registry: Arc<OpRegistry<C>>,
}

/// 本地 JSON-RPC 服务容器。
pub struct Server<C> {
    shared: Arc<Shared<C>>,
}

impl<C: Send + Sync + 'static> Server<C> {
    pub fn new(core: Arc<C>, registry: Arc<OpRegistry<C>>) -> Self {
        Self {
            shared: Arc::new(Shared { core, registry }),
        }
    }

    /// 路由表，可配合 `tower::ServiceExt::oneshot` 做单测。
    pub fn router(&self) -> Router {
        Router::new()
            .route("/rpc", post(handle_rpc::<C>))
            .route("/ws", get(handle_ws::<C>))
            .route("/healthz", get(healthz))
            .route("/v1/ops", get(list_ops::<C>))
            .with_state(Arc::clone(&self.shared))
    }

    /// 绑定并服务到 `shutdown` 完成（优雅关闭）。
    pub async fn run(
        self,
        bind: SocketAddr,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(bind).await?;
        axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await
    }
}

#[derive(Serialize)]
struct SuccessResponse {
    jsonrpc: &'static str,
    id: serde_json::Value,
    result: serde_json::Value,
}

#[derive(Serialize)]
struct ErrorResponse {
    jsonrpc: &'static str,
    id: serde_json::Value,
    error: ErrorBody,
}

#[derive(Serialize)]
struct ErrorBody {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<serde_json::Value>,
}

fn error_response(
    id: serde_json::Value,
    code: i32,
    message: impl Into<String>,
    data: Option<serde_json::Value>,
) -> serde_json::Value {
    serde_json::to_value(ErrorResponse {
        jsonrpc: "2.0",
        id,
        error: ErrorBody {
            code,
            message: message.into(),
            data,
        },
    })
    .expect("错误响应可序列化")
}

fn json_response(value: serde_json::Value) -> Response {
    Json(value).into_response()
}

fn error_code(code: &str) -> i32 {
    match code {
        "UNKNOWN_COMMAND" => -32601,
        "INVALID_ARGS" => -32602,
        _ => -32000,
    }
}

/// 处理一个 JSON-RPC 请求；通知返回 `None`。
async fn process<C>(shared: &Shared<C>, raw: serde_json::Value) -> Option<serde_json::Value>
where
    C: Send + Sync + 'static,
{
    if raw.is_array() {
        return Some(error_response(
            serde_json::Value::Null,
            -32600,
            "批量请求不受支持",
            None,
        ));
    }
    let serde_json::Value::Object(request) = raw else {
        return Some(error_response(
            serde_json::Value::Null,
            -32600,
            "请求必须是 JSON 对象",
            None,
        ));
    };
    let id = request
        .get("id")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    if let Some(jsonrpc) = request.get("jsonrpc")
        && jsonrpc != "2.0"
    {
        return Some(error_response(
            id,
            -32600,
            "jsonrpc 版本必须为 \"2.0\"",
            None,
        ));
    }
    let Some(serde_json::Value::String(method)) = request.get("method") else {
        return Some(error_response(id, -32600, "method 必须是字符串", None));
    };
    let method = method.clone();
    let params = match request.get("params") {
        None | Some(serde_json::Value::Null) => serde_json::Value::Null,
        Some(value @ serde_json::Value::Object(_)) => value.clone(),
        Some(_) => {
            let error = crate::error::CommandError::invalid_args(&method, "参数必须是 JSON 对象");
            let data = serde_json::to_value(&error).ok();
            let message = error.message;
            return Some(error_response(id, -32602, message, data));
        }
    };
    let outcome = shared
        .registry
        .dispatch(Arc::clone(&shared.core), &method, params)
        .await;
    if !request.contains_key("id") {
        return None;
    }
    Some(match outcome {
        Ok(result) => serde_json::to_value(SuccessResponse {
            jsonrpc: "2.0",
            id,
            result,
        })
        .expect("成功响应可序列化"),
        Err(error) => {
            let data = serde_json::to_value(&error).ok();
            let message = error.message;
            serde_json::to_value(ErrorResponse {
                jsonrpc: "2.0",
                id,
                error: ErrorBody {
                    code: error_code(&error.code),
                    message,
                    data,
                },
            })
            .expect("错误响应可序列化")
        }
    })
}

fn parse_error_response() -> serde_json::Value {
    error_response(serde_json::Value::Null, -32700, "请求不是合法的 JSON", None)
}

async fn handle_rpc<C>(
    State(shared): State<Arc<Shared<C>>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response
where
    C: Send + Sync + 'static,
{
    let is_json = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(';').next().unwrap_or_default().trim() == "application/json"
        });
    if !is_json {
        return axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let Ok(request) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return json_response(parse_error_response());
    };
    match process(&shared, request).await {
        Some(response) => json_response(response),
        None => axum::http::StatusCode::NO_CONTENT.into_response(),
    }
}

async fn healthz() -> &'static str {
    "ok"
}

async fn list_ops<C>(State(shared): State<Arc<Shared<C>>>) -> Response
where
    C: Send + Sync + 'static,
{
    let ops: Vec<serde_json::Value> = shared
        .registry
        .metas()
        .map(|meta| {
            serde_json::json!({
                "name": meta.name,
                "args": meta
                    .args
                    .iter()
                    .map(|arg| serde_json::json!({
                        "key": arg.key,
                        "optional": arg.optional,
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(ops).into_response()
}

async fn handle_ws<C>(ws: WebSocketUpgrade, State(shared): State<Arc<Shared<C>>>) -> Response
where
    C: Send + Sync + 'static,
{
    ws.on_upgrade(move |socket| handle_socket(socket, shared))
}

async fn handle_socket<C>(socket: WebSocket, shared: Arc<Shared<C>>)
where
    C: Send + Sync + 'static,
{
    let (mut sink, mut incoming) = socket.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<WsFrame>(256);
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if sink.send(frame).await.is_err() {
                break;
            }
        }
    });
    let mut events = crate::events::subscribe();
    let forward_tx = tx.clone();
    let forwarder = tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(envelope) => {
                    let params = match &envelope.target {
                        Some(target) => serde_json::json!({
                            "event": envelope.name,
                            "target": target,
                            "payload": envelope.payload,
                        }),
                        None => serde_json::json!({
                            "event": envelope.name,
                            "payload": envelope.payload,
                        }),
                    };
                    let frame = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "event",
                        "params": params,
                    });
                    if forward_tx
                        .send(WsFrame::Text(frame.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    crate::log_warn!("rpc.server", "事件转发落后，已跳过 {skipped} 条事件");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    while let Some(frame) = incoming.next().await {
        match frame {
            Ok(WsFrame::Text(text)) => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(request) => {
                    let shared = Arc::clone(&shared);
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        if let Some(response) = process(&shared, request).await {
                            let _ = tx.send(WsFrame::Text(response.to_string().into())).await;
                        }
                    });
                }
                Err(_) => {
                    let _ = tx
                        .send(WsFrame::Text(parse_error_response().to_string().into()))
                        .await;
                }
            },
            Ok(WsFrame::Binary(_)) => {
                let _ = tx
                    .send(WsFrame::Text(parse_error_response().to_string().into()))
                    .await;
            }
            Ok(WsFrame::Ping(payload)) => {
                let _ = tx.send(WsFrame::Pong(payload)).await;
            }
            Ok(WsFrame::Close(_)) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    forwarder.abort();
    drop(tx);
    let _ = writer.await;
}

#[cfg(test)]
mod tests {
    use super::Server;
    use crate::error::CommandError;
    use crate::rpc::{ArgMeta, Args, OpMeta, OpRegistry};
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::http::{Method, Request, StatusCode};
    use axum::response::Response;
    use futures_util::SinkExt;
    use futures_util::StreamExt;
    use futures_util::stream::{SplitSink, SplitStream};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio_tungstenite::MaybeTlsStream;
    use tokio_tungstenite::tungstenite::Message as ClientFrame;
    use tower::ServiceExt;

    struct Ctx;

    static FAST: OpMeta = OpMeta {
        name: "fast",
        args: &[],
    };
    static FAIL: OpMeta = OpMeta {
        name: "fail",
        args: &[],
    };
    static SLOW: OpMeta = OpMeta {
        name: "slow",
        args: &[],
    };
    static ARGY: OpMeta = OpMeta {
        name: "argy",
        args: &[ArgMeta {
            key: "count",
            optional: false,
        }],
    };

    fn test_server() -> Server<Ctx> {
        let mut registry = OpRegistry::<Ctx>::new();
        registry.insert(&FAST, |_core, args| {
            Box::pin(async move { Ok(serde_json::json!({ "echo": args })) })
        });
        registry.insert(&FAIL, |_core, _args| {
            Box::pin(async {
                Err(CommandError::new("AUTH_REQUIRED", "请重新连接 osu! 账号"))
            })
        });
        registry.insert(&SLOW, |_core, _args| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(serde_json::json!("done"))
            })
        });
        registry.insert(&ARGY, |_core, args| {
            Box::pin(async move {
                let mut parsed = Args::parse("argy", args)?;
                let count: u32 = parsed.take("count")?;
                Ok(serde_json::json!(count))
            })
        });
        Server::new(Arc::new(Ctx), Arc::new(registry))
    }

    async fn post_rpc(router: &axum::Router, body: &str) -> Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/rpc")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn get_route(router: &axum::Router, uri: &str) -> Response {
        router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn response_json(response: Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    type WsSocket = tokio_tungstenite::WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
    type WsSink = SplitSink<WsSocket, ClientFrame>;
    type WsIncoming = SplitStream<WsSocket>;

    async fn spawn_server() -> std::net::SocketAddr {
        let server = test_server();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(server.run(address, std::future::pending()));
        address
    }

    async fn connect_ws(address: std::net::SocketAddr) -> (WsSink, WsIncoming) {
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .unwrap();
        socket.split()
    }

    async fn send_text(sink: &mut WsSink, text: &str) {
        sink.send(ClientFrame::Text(text.to_owned().into()))
            .await
            .unwrap();
    }

    async fn recv_response(incoming: &mut WsIncoming) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, incoming.next())
                .await
                .expect("等待响应超时")
                .expect("连接已关闭")
                .unwrap();
            let ClientFrame::Text(text) = frame else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            if value.get("id").is_some() {
                return value;
            }
        }
    }

    async fn recv_event_frame(incoming: &mut WsIncoming, event: &str) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline - tokio::time::Instant::now();
            let frame = tokio::time::timeout(remaining, incoming.next())
                .await
                .expect("等待事件帧超时")
                .expect("连接已关闭")
                .unwrap();
            let ClientFrame::Text(text) = frame else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            if value["method"] == "event" && value["params"]["event"] == event {
                return value;
            }
        }
    }

    #[tokio::test]
    async fn http_returns_result_for_successful_op() {
        let router = test_server().router();
        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"2.0","id":1,"method":"fast","params":{"a":2}}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], 1);
        assert_eq!(value["result"]["echo"]["a"], 2);
    }

    #[tokio::test]
    async fn http_maps_op_error_with_data() {
        let router = test_server().router();
        let response = post_rpc(&router, r#"{"jsonrpc":"2.0","id":2,"method":"fail"}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["id"], 2);
        assert_eq!(value["error"]["code"], -32000);
        assert_eq!(value["error"]["data"]["code"], "AUTH_REQUIRED");
        assert_eq!(value["error"]["message"], "请重新连接 osu! 账号");
    }

    #[tokio::test]
    async fn http_reports_unknown_op() {
        let router = test_server().router();
        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"2.0","id":3,"method":"missing","params":{}}"#,
        )
        .await;
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32601);
        assert_eq!(value["error"]["data"]["code"], "UNKNOWN_COMMAND");
        assert_eq!(value["error"]["message"], "未知命令：missing");
    }

    #[tokio::test]
    async fn http_reports_invalid_params() {
        let router = test_server().router();
        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"2.0","id":4,"method":"fast","params":[1,2]}"#,
        )
        .await;
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32602);
        assert_eq!(value["error"]["data"]["code"], "INVALID_ARGS");

        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"2.0","id":5,"method":"argy","params":{"count":"x"}}"#,
        )
        .await;
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32602);
        assert_eq!(value["error"]["data"]["code"], "INVALID_ARGS");
    }

    #[tokio::test]
    async fn http_reports_parse_error() {
        let router = test_server().router();
        let response = post_rpc(&router, "{not json").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32700);
        assert!(value["id"].is_null());
        assert!(value["error"].get("data").is_none());
    }

    #[tokio::test]
    async fn http_reports_invalid_request() {
        let router = test_server().router();
        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"1.0","id":6,"method":"fast","params":{}}"#,
        )
        .await;
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32600);
        assert_eq!(value["id"], 6);

        let response = post_rpc(&router, r#"{"jsonrpc":"2.0","params":{}}"#).await;
        let value = response_json(response).await;
        assert_eq!(value["error"]["code"], -32600);
        assert!(value["id"].is_null());
    }

    #[tokio::test]
    async fn http_rejects_non_json_content_type() {
        let router = test_server().router();
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/rpc")
                    .header(CONTENT_TYPE, "text/plain")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"fast"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn http_notification_executes_without_response() {
        let router = test_server().router();
        let response = post_rpc(
            &router,
            r#"{"jsonrpc":"2.0","method":"fast","params":{"a":1}}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.is_empty());
    }

    #[tokio::test]
    async fn healthz_returns_ok() {
        let router = test_server().router();
        let response = get_route(&router, "/healthz").await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"ok");
    }

    #[tokio::test]
    async fn ops_endpoint_lists_sorted_metas() {
        let router = test_server().router();
        let response = get_route(&router, "/v1/ops").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = response_json(response).await;
        let names: Vec<&str> = value
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["argy", "fail", "fast", "slow"]);
        let argy = value
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "argy")
            .unwrap();
        assert_eq!(
            argy["args"],
            serde_json::json!([{ "key": "count", "optional": false }])
        );
    }

    #[tokio::test]
    async fn ws_round_trips_a_request() {
        let address = spawn_server().await;
        let (mut sink, mut incoming) = connect_ws(address).await;
        send_text(
            &mut sink,
            r#"{"jsonrpc":"2.0","id":42,"method":"fast","params":{"a":7}}"#,
        )
        .await;
        let value = recv_response(&mut incoming).await;
        assert_eq!(value["id"], 42);
        assert_eq!(value["result"]["echo"]["a"], 7);
    }

    #[tokio::test]
    async fn ws_delivers_bus_events_as_notifications() {
        let address = spawn_server().await;
        let (_sink, mut incoming) = connect_ws(address).await;
        let event_name = "server.test.ws_event_notifications";
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            crate::events::emit_to("overlay", event_name, &serde_json::json!({ "n": 1 }));
            match tokio::time::timeout(
                Duration::from_millis(400),
                recv_event_frame(&mut incoming, event_name),
            )
            .await
            {
                Ok(frame) => {
                    assert_eq!(frame["method"], "event");
                    assert_eq!(frame["params"]["event"], event_name);
                    assert_eq!(frame["params"]["target"], "overlay");
                    assert_eq!(frame["params"]["payload"]["n"], 1);
                    break;
                }
                Err(_) if std::time::Instant::now() < deadline => continue,
                Err(_) => panic!("未收到事件通知帧"),
            }
        }
    }

    #[tokio::test]
    async fn ws_handles_requests_concurrently() {
        let address = spawn_server().await;
        let (mut sink, mut incoming) = connect_ws(address).await;
        send_text(&mut sink, r#"{"jsonrpc":"2.0","id":1,"method":"slow"}"#).await;
        send_text(
            &mut sink,
            r#"{"jsonrpc":"2.0","id":2,"method":"fast","params":{"a":1}}"#,
        )
        .await;
        let first = recv_response(&mut incoming).await;
        let second = recv_response(&mut incoming).await;
        assert_eq!(first["id"], 2);
        assert_eq!(first["result"]["echo"]["a"], 1);
        assert_eq!(second["id"], 1);
        assert_eq!(second["result"], "done");
    }

    #[tokio::test]
    async fn ws_invalid_text_gets_parse_error_and_connection_stays_open() {
        let address = spawn_server().await;
        let (mut sink, mut incoming) = connect_ws(address).await;
        send_text(&mut sink, "not json").await;
        let error = recv_response(&mut incoming).await;
        assert_eq!(error["error"]["code"], -32700);
        assert!(error["id"].is_null());
        send_text(
            &mut sink,
            r#"{"jsonrpc":"2.0","id":7,"method":"fast","params":{"a":3}}"#,
        )
        .await;
        let value = recv_response(&mut incoming).await;
        assert_eq!(value["id"], 7);
        assert_eq!(value["result"]["echo"]["a"], 3);
    }
}
