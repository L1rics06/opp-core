//! op 宏的测试 op 与登记断言。

use std::sync::Arc;

use crate::{CommandResult, Core, op, register_ops};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EchoOut {
    client: String,
    path: Option<String>,
    time_ms: u32,
}

#[op]
pub async fn echo_async(
    core: &Core,
    client: String,
    path: Option<String>,
    time_ms: u32,
) -> CommandResult<EchoOut> {
    let _ = core;
    Ok(EchoOut {
        client,
        path,
        time_ms,
    })
}

#[op]
pub fn sync_op(core: &Core, mut ids: Vec<i32>) -> CommandResult<usize> {
    let _ = core;
    ids.shrink_to_fit();
    Ok(ids.len())
}

#[op]
pub fn sync_bare(core: &Core) -> String {
    let _ = core;
    "sync-bare-ok".to_string()
}

#[op]
pub async fn bare_unit(core: &Core) {
    let _ = core;
}

#[op]
pub fn panicking(core: &Core) -> CommandResult<()> {
    let _ = core;
    panic!("boom in sync op")
}

#[op]
pub fn thread_id_of_sync_op(core: &Core) -> String {
    let _ = core;
    format!("{:?}", std::thread::current().id())
}

#[tokio::test]
async fn camel_case_keys_are_accepted() {
    let core = Arc::new(Core);
    let out = crate::ops::dispatch(
        core,
        "echo_async",
        serde_json::json!({"client": "stable", "timeMs": 3}),
    )
    .await
    .unwrap();
    assert_eq!(out["time_ms"], 3);
    assert!(out["path"].is_null());
}

#[tokio::test]
async fn option_argument_accepts_missing_and_null() {
    let core = Arc::new(Core);
    let missing = crate::ops::dispatch(
        Arc::clone(&core),
        "echo_async",
        serde_json::json!({"client": "stable", "timeMs": 1}),
    )
    .await
    .unwrap();
    assert!(missing["path"].is_null());
    let explicit_null = crate::ops::dispatch(
        Arc::clone(&core),
        "echo_async",
        serde_json::json!({"client": "stable", "path": null, "timeMs": 1}),
    )
    .await
    .unwrap();
    assert!(explicit_null["path"].is_null());
    let present = crate::ops::dispatch(
        core,
        "echo_async",
        serde_json::json!({"client": "stable", "path": "stable/path", "timeMs": 1}),
    )
    .await
    .unwrap();
    assert_eq!(present["path"], "stable/path");
}

#[tokio::test]
async fn required_argument_missing_is_invalid_args() {
    let core = Arc::new(Core);
    let error = crate::ops::dispatch(core, "echo_async", serde_json::json!({"timeMs": 1}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
}

#[tokio::test]
async fn unknown_keys_are_ignored() {
    let core = Arc::new(Core);
    let out = crate::ops::dispatch(
        core,
        "echo_async",
        serde_json::json!({"client": "stable", "timeMs": 5, "extraKey": true}),
    )
    .await
    .unwrap();
    assert_eq!(out["time_ms"], 5);
    assert_eq!(out["client"], "stable");
}

#[tokio::test]
async fn null_args_work_for_no_argument_op() {
    let core = Arc::new(Core);
    let out = crate::ops::dispatch(core, "bare_unit", serde_json::Value::Null)
        .await
        .unwrap();
    assert_eq!(out, serde_json::Value::Null);
}

#[tokio::test]
async fn sync_op_runs_off_caller_thread() {
    let core = Arc::new(Core);
    let caller = format!("{:?}", std::thread::current().id());
    let out = crate::ops::dispatch(core, "thread_id_of_sync_op", serde_json::Value::Null)
        .await
        .unwrap();
    assert_ne!(out.as_str().unwrap(), caller.as_str());
}

#[tokio::test]
async fn panicking_sync_op_reports_task_failed() {
    let core = Arc::new(Core);
    let error = crate::ops::dispatch(core, "panicking", serde_json::Value::Null)
        .await
        .unwrap_err();
    assert_eq!(error.code, "OP_TASK_FAILED");
    assert!(!error.message.contains("boom in sync op"));
}

#[tokio::test]
async fn bare_return_values_are_encoded() {
    let core = Arc::new(Core);
    let bare = crate::ops::dispatch(Arc::clone(&core), "sync_bare", serde_json::Value::Null)
        .await
        .unwrap();
    assert!(bare.is_string());
    let counted = crate::ops::dispatch(core, "sync_op", serde_json::json!({"ids": [1, 2, 3]}))
        .await
        .unwrap();
    assert_eq!(counted, serde_json::json!(3));
}

#[tokio::test]
async fn op_meta_reports_camel_case_keys_and_optional_flags() {
    let meta = crate::ops::registry().get("echo_async").unwrap();
    assert_eq!(meta.name, "echo_async");
    assert_eq!(meta.args.len(), 3);
    assert_eq!(meta.args[0].key, "client");
    assert!(!meta.args[0].optional);
    assert_eq!(meta.args[1].key, "path");
    assert!(meta.args[1].optional);
    assert_eq!(meta.args[2].key, "timeMs");
    assert!(!meta.args[2].optional);
}

#[tokio::test]
async fn all_test_ops_are_registered() {
    let names: Vec<&str> = crate::ops::registry().names().collect();
    for name in [
        "echo_async",
        "sync_op",
        "sync_bare",
        "bare_unit",
        "panicking",
        "thread_id_of_sync_op",
    ] {
        assert!(names.contains(&name), "缺少 op `{name}`");
    }
}

register_ops![
    echo_async,
    sync_op,
    sync_bare,
    bare_unit,
    panicking,
    thread_id_of_sync_op
];
