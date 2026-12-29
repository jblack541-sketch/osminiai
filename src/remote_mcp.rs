use crate::{dashboard::DashboardState, host, McpServer};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json, RequestExt,
};
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};

fn allowed(name: &str) -> bool {
    matches!(
        name,
        "session_list"
            | "team_context"
            | "vfs_read"
            | "vfs_write"
            | "vfs_append"
            | "vfs_delete"
            | "vfs_list"
            | "vfs_stat"
            | "vfs_glob"
            | "vfs_search"
            | "vfs_diff"
            | "native_run"
            | "native_start"
            | "native_log"
            | "native_list"
            | "native_stop"
            | "http_fetch"
            | "skills_run"
            | "skills_list"
            | "task_list"
            | "task_status"
            | "task_submit"
            | "task_cancel"
            | "task_wait"
            | "memory_get"
            | "memory_set"
            | "memory_search"
            | "wasm_run"
            | "mounts_list"
    )
}

pub(crate) async fn handle(State(state): State<DashboardState>, req: Request) -> Response {
    if !host::load(&state.kernel.config().home).is_ok_and(|p| p.remote_mcp) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !peer.ip().is_loopback()
        && !matches!(peer.ip(),IpAddr::V4(ip) if ip.is_private() || matches!(ip.octets(), [100,64..=127,_,_]))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(Json(input)) = req.extract::<Json<Value>, _>().await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let args = &input["params"]["arguments"];
    let permitted = match input["method"].as_str() {
        Some(
            "initialize"
            | "initialized"
            | "notifications/initialized"
            | "ping"
            | "tools/list"
            | "resources/list"
            | "resources/read"
            | "prompts/list"
            | "prompts/get",
        ) => true,
        Some("tools/call") => match input["params"]["name"].as_str() {
            Some("vfs_write" | "vfs_append" | "vfs_delete") => args.get("owner").is_none(),
            Some("task_submit") => args["payload"]["arguments"].get("owner").is_none(),
            Some(name) => allowed(name),
            None => false,
        },
        _ => false,
    };
    if !permitted {
        return StatusCode::FORBIDDEN.into_response();
    }
    let list = input["method"] == "tools/list";
    let Some(mut reply) = McpServer::new(state.kernel).handle_value(input).await else {
        return StatusCode::ACCEPTED.into_response();
    };
    if list {
        if let Some(tools) = reply["result"]["tools"].as_array_mut() {
            tools.retain(|t| t["name"].as_str().is_some_and(allowed));
            for tool in tools {
                if let Some(props) = tool["inputSchema"]["properties"].as_object_mut() {
                    props.remove("owner");
                }
            }
        }
    }
    Json(reply).into_response()
}

#[cfg(test)]
#[tokio::test]
async fn team_context_is_listed_and_reads_kernel_home() {
    use crate::companion::team::{context, tests::state};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let server = McpServer::new(state(home).await.kernel);
    let list = server
        .handle_value(json!({"id":1,"method":"tools/list"}))
        .await
        .unwrap();
    assert!(allowed("team_context"));
    assert!(list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "team_context"));
    let mut settings = context::Settings::default();
    settings.share = true;
    settings.note = "context test".into();
    settings.add_folder(home).unwrap();
    settings.save(home).unwrap();
    let reply = server
        .handle_value(json!({"id":2,"method":"tools/call","params":{"name":"team_context"}}))
        .await
        .unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        context::reply(home, None).unwrap()
    );
}

#[cfg(test)]
pub(crate) async fn check_routes(state: &DashboardState, remote: &axum::Router, auth: &str) {
    use serde_json::json;
    use tower::ServiceExt;
    let request = |method: &str, params: Value, ip: &str, token: &str| {
        let mut req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("authorization", token)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({"method":method,"id":1,"params":params}).to_string(),
            ))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(
            format!("{ip}:1234").parse::<SocketAddr>().unwrap(),
        ));
        remote.clone().oneshot(req)
    };
    let lan = "192.168.1.2";
    for method in [
        "resources/list",
        "resources/read",
        "prompts/list",
        "prompts/get",
    ] {
        assert_eq!(
            request(method, json!({}), lan, auth)
                .await
                .unwrap()
                .status(),
            404
        );
    }
    crate::host::admin(
        &state.kernel.config().home,
        crate::host::Action::RemoteMcp { enabled: true },
    )
    .unwrap();
    for (ip, name, expected) in [
        ("100.64.0.2", "session_list", 200),
        ("192.168.1.2", "approvals_decide", 403),
        ("192.168.1.2", "desktop_screenshot", 403),
        ("192.168.1.2", "desktop_type", 403),
        ("192.168.1.2", "desktop_windows", 403),
        ("192.168.1.2", "desktop_click", 403),
        ("192.168.1.2", "desktop_double_click", 403),
        ("192.168.1.2", "desktop_right_click", 403),
        ("192.168.1.2", "desktop_scroll", 403),
        ("192.168.1.2", "desktop_key", 403),
        ("192.168.1.2", "lock_acquire", 403),
        ("203.0.113.1", "session_list", 403),
    ] {
        assert_eq!(
            request("tools/call", json!({"name":name}), ip, auth)
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    for params in [
        json!({"name":"vfs_write","arguments":{"owner":"alice"}}),
        json!({"name":"task_submit","arguments":{"payload":{"tool":"vfs_write","arguments":{"owner":"alice"}}}}),
    ] {
        assert_eq!(
            request("tools/call", params, lan, auth)
                .await
                .unwrap()
                .status(),
            403
        );
    }
    host::admin(
        &state.kernel.config().home,
        host::Action::Secret {
            name: "remote".into(),
            kind: "env".into(),
            key: "TOKEN".into(),
            target: "fake".into(),
            value: "secret123".into(),
        },
    )
    .unwrap();
    state
        .kernel
        .vfs_write("default", "public", b"before secret123")
        .unwrap();
    state
        .kernel
        .vfs_write("default", "secret123", b"hidden")
        .unwrap();
    for (method, params, expected) in [
        (
            "resources/list",
            json!({}),
            "osminiai://workspace/default/public",
        ),
        (
            "resources/read",
            json!({"uri":"osminiai://workspace/default/public"}),
            "before [REDACTED]",
        ),
        (
            "resources/read",
            json!({"uri":"osminiai://workspace/default/mounts/app/file"}),
            "error",
        ),
        ("prompts/list", json!({}), "workspace-review"),
        (
            "prompts/get",
            json!({"name":"change-plan","arguments":{"goal":"check secret123"}}),
            "check [REDACTED]",
        ),
    ] {
        assert_eq!(
            request(method, params.clone(), lan, "Bearer invalid")
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            request(method, params.clone(), "203.0.113.1", auth)
                .await
                .unwrap()
                .status(),
            403
        );
        let reply = request(method, params, lan, auth).await.unwrap();
        assert_eq!(reply.status(), 200);
        let body = axum::body::to_bytes(reply.into_body(), 65536)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("secret123"));
    }
}
