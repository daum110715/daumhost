use crate::service::DaemonApp;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use daumhost_core::approval::strip_verbatim_prefix;
use daumhost_core::config::{AppConfig, ManageMode, ShellRule, WorkspaceEntry};
use daumhost_core::protocol::MAX_CLIP_BYTES;
use daumhost_core::workspace::within_path;
use futures_util::StreamExt;
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;

#[derive(Clone)]
struct UiState {
    app: Arc<DaemonApp>,
    web_dist: PathBuf,
}

fn check_local_host(headers: &HeaderMap) -> Result<(), StatusCode> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if !matches!(host, "127.0.0.1" | "localhost") {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

fn check_post_guard(headers: &HeaderMap, app: &DaemonApp, sensitive: bool) -> Result<(), StatusCode> {
    check_local_host(headers)?;
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        if !origin.is_empty()
            && !origin.starts_with("http://127.0.0.1")
            && !origin.starts_with("http://localhost")
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let hdr = headers
        .get("x-daumhost")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if hdr != "1" {
        return Err(StatusCode::FORBIDDEN);
    }
    if sensitive {
        let tok = headers
            .get("x-shell-local")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if tok != app.shell_token {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}

fn resolve_safe_child(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.contains('\0') {
        return None;
    }
    let root_canon = strip_verbatim_prefix(&std::fs::canonicalize(root).ok()?);
    let candidate = root_canon.join(rel);
    let cand_canon = strip_verbatim_prefix(&std::fs::canonicalize(&candidate).ok()?);
    if !within_path(&cand_canon, &root_canon) {
        return None;
    }
    Some(cand_canon)
}

pub fn build_ui_router(app: Arc<DaemonApp>, web_dist: PathBuf) -> Router {
    let state = UiState { app, web_dist };
    Router::new()
        .route("/", get(serve_index))
        .route("/state", get(get_state))
        .route("/events", get(get_events))
        .route("/tray", get(get_tray))
        .route("/files/*path", get(serve_keep_file))
        .route("/assets/*path", get(serve_web_asset))
        .route("/pause", post(post_pause))
        .route("/resume", post(post_resume))
        .route("/reconnect", post(post_reconnect))
        .route("/config", post(post_config))
        .route("/parallel", post(post_parallel))
        .route("/shell/enabled", post(post_shell_enabled))
        .route("/shell/yolo", post(post_shell_yolo))
        .route("/shell/decide", post(post_shell_decide))
        .route("/shell/remove", post(post_shell_remove))
        .route("/manage", post(post_manage))
        .route("/manage/decide", post(post_manage_decide))
        .route("/clipboard", post(post_clipboard))
        .route(
            "/clip",
            post(post_clip_ingest).layer(axum::extract::DefaultBodyLimit::max(MAX_CLIP_BYTES)),
        )
        .route("/elevate", post(post_elevate))
        .route("/theme", post(post_theme))
        .route("/autostart", post(post_autostart))
        .route("/shortcut", post(post_shortcut))
        .route("/autoupdate", post(post_autoupdate))
        .route("/rest-on", post(post_rest_on))
        .route("/rest-off", post(post_rest_off))
        .route("/reveal", post(post_reveal))
        .route("/relay/ping", post(post_relay_ping))
        .route("/relay/peers", post(post_relay_peers))
        .route("/update/channel", post(post_update_channel))
        .route("/update/check", post(post_update_check))
        .route("/update/apply", post(post_update_apply))
        .route("/update/rollback", post(post_update_rollback))
        .route("/update/restart", post(post_update_restart))
        .route("/quit", post(post_quit))
        .with_state(state)
}

pub async fn serve_ui(port: u16, app: Arc<DaemonApp>, web_dist: PathBuf) -> std::io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_ui_router(app, web_dist)).await
}

async fn serve_index(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    let index_path = st.web_dist.join("index.html");
    let html = match std::fs::read_to_string(&index_path) {
        Ok(content) => {
            let injected = format!(
                "<script>window.__DAUMHOST_LOCAL_TOKEN__={:?};</script>",
                st.app.shell_token
            );
            if content.contains("</head>") {
                content.replacen("</head>", &format!("{injected}</head>"), 1)
            } else {
                format!("{injected}{content}")
            }
        }
        Err(_) => format!(
            "<!doctype html><html><body><h2>Daumhost Daemon Running</h2>\
             <p>Web UI build not found at <code>{}</code>. Run <code>npm run build</code> in <code>apps/web</code>.</p>\
             <p>API state: <a href=\"/state\">/state</a></p></body></html>",
            index_path.display()
        ),
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/html; charset=utf-8")
        .header("cache-control", "no-store")
        .header("x-frame-options", "DENY")
        .body(Body::from(html))
        .unwrap()
}

async fn serve_web_asset(
    State(st): State<UiState>,
    headers: HeaderMap,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    let assets_root = st.web_dist.join("assets");
    let Some(file) = resolve_safe_child(&assets_root, &rel) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match std::fs::read(&file) {
        Ok(bytes) => {
            let ct = content_type_for(&file);
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", ct)
                .header("cache-control", "public, max-age=31536000, immutable")
                .body(Body::from(bytes))
                .unwrap()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_keep_file(
    State(st): State<UiState>,
    headers: HeaderMap,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    let Some(file) = resolve_safe_child(&st.app.keep_dir, &rel) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(ct) = crate::service::is_media_ext(&file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !file.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = std::fs::read(&file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total = bytes.len();
    if let Some(range_hdr) = headers.get("range").and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_hdr.strip_prefix("bytes=") {
            let mut parts = spec.splitn(2, '-');
            let start_s = parts.next().unwrap_or("").trim();
            let end_s = parts.next().unwrap_or("").trim();
            let parsed = if start_s.is_empty() {
                end_s.parse::<usize>().ok().map(|n| (total.saturating_sub(n), total.saturating_sub(1)))
            } else {
                start_s.parse::<usize>().ok().map(|s| {
                    let e = if end_s.is_empty() {
                        total.saturating_sub(1)
                    } else {
                        end_s.parse::<usize>().unwrap_or(total.saturating_sub(1)).min(total.saturating_sub(1))
                    };
                    (s, e)
                })
            };
            if let Some((start, end)) = parsed {
                if total == 0 || start >= total || start > end {
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header("content-range", format!("bytes */{total}"))
                        .body(Body::empty())
                        .unwrap();
                }
                let slice = bytes[start..=end].to_vec();
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("content-type", ct)
                    .header("accept-ranges", "bytes")
                    .header("cache-control", "private, max-age=300")
                    .header("content-range", format!("bytes {start}-{end}/{total}"))
                    .header("content-length", slice.len().to_string())
                    .body(Body::from(slice))
                    .unwrap();
            }
        }
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", ct)
        .header("accept-ranges", "bytes")
        .header("cache-control", "private, max-age=300")
        .header("content-length", total.to_string())
        .body(Body::from(bytes))
        .unwrap()
}

async fn get_state(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    Json(st.app.ui_state_json()).into_response()
}

async fn get_tray(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::from(st.app.tray_text()))
        .unwrap()
}

async fn get_events(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_local_host(&headers) {
        return c.into_response();
    }
    let initial_state = serde_json::to_string(&st.app.ui_state_json()).unwrap_or_default();
    let initial_feed = {
        let rt = st.app.runtime.read().unwrap();
        serde_json::to_string(&rt.feed).unwrap_or_else(|_| "[]".into())
    };
    let initial = Bytes::from(format!(
        "data: {initial_state}\n\nevent: lines\ndata: {initial_feed}\n\n"
    ));

    let rx = st.app.sse_tx.subscribe();
    let live = BroadcastStream::new(rx).filter_map(|res| async move {
        match res {
            Ok(msg) => Some(Ok::<Bytes, std::io::Error>(Bytes::from(msg))),
            Err(_) => None,
        }
    });
    let stream = futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(initial) })
        .chain(live);

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn err_400(msg: impl ToString) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.to_string() })),
    )
        .into_response()
}

fn config_save_failed() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "无法保存本机设置，请确认配置目录可写后重试。" })),
    )
        .into_response()
}

fn change_config(
    app: &DaemonApp,
    change: impl FnOnce(&mut AppConfig) -> Result<(), &'static str>,
) -> Result<(), Response> {
    let mut rt = app.runtime.write().unwrap();
    let mut next = rt.config.clone();
    change(&mut next).map_err(err_400)?;
    app.save_config_locked(&next).map_err(|_| config_save_failed())?;
    rt.config = next;
    Ok(())
}

async fn post_pause(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.paused = true;
        Ok(())
    }) {
        return response;
    }
    st.app.scheduler.set_accepting(false);
    st.app.shell_approvals.clear();
    st.app.manage_approvals.clear();
    st.app.opened_folders.clear();
    st.app.sync_tunnel_from_config();
    st.app.sync_keep_awake();
    st.app.note("daumhost", "已暂停接收任务，隧道已关闭");
    Json(st.app.ui_state_json()).into_response()
}

async fn post_resume(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.paused = false;
        Ok(())
    }) {
        return response;
    }
    st.app.scheduler.set_accepting(true);
    st.app.sync_tunnel_from_config();
    st.app.sync_keep_awake();
    st.app.note("daumhost", "已恢复接收任务");
    Json(st.app.ui_state_json()).into_response()
}

async fn post_reconnect(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Some(ref sup) = *st.app.tunnel.lock().unwrap() {
        sup.reconnect();
    }
    if let Some(ref rsup) = *st.app.relay.lock().unwrap() {
        rsup.reconnect();
    }
    st.app.note("tunnel", "手动重新连接");
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct ConfigPatch {
    ssh: Option<daumhost_core::config::SshConfig>,
    relay: Option<daumhost_core::config::RelayConfig>,
    workspaces: Option<Vec<WorkspaceEntry>>,
}

async fn post_config(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    // Validate every section BEFORE mutating or saving config.json (no partial persistence on 400).
    let parsed_ssh = if let Some(ssh) = patch.ssh {
        let target = ssh.target.trim().to_string();
        let port = ssh.port.trim().to_string();
        let via = ssh.via.trim().to_string();
        if !port.is_empty() && (port.len() > 5 || !port.chars().all(|c| c.is_ascii_digit())) {
            return err_400("端口必须是数字");
        }
        if target.starts_with('-') || target.chars().any(char::is_whitespace) {
            return err_400("SSH 地址的格式应为「用户名@服务器」");
        }
        if !via.is_empty()
            && !via.starts_with("http://")
            && !via.starts_with("https://")
        {
            return err_400("经由地址应以 http:// 或 https:// 开头");
        }
        Some((target, port, via))
    } else {
        None
    };

    let parsed_ws = if let Some(ws) = patch.workspaces {
        match st.app.validate_and_apply_workspaces(ws) {
            Ok(mut v) => {
                st.app.adopt_new_workspaces(&mut v);
                Some(v)
            }
            Err(e) => return err_400(e),
        }
    } else {
        None
    };

    let mut need_reconnect = false;
    if let Err(response) = change_config(&st.app, |config| {
        if let Some((target, port, via)) = parsed_ssh {
            if config.ssh.target != target || config.ssh.port != port || config.ssh.via != via {
                need_reconnect = true;
                config.ssh.target = target;
                config.ssh.port = port;
                config.ssh.via = via;
            }
        }
        if let Some(relay) = patch.relay {
            if config.relay != relay {
                need_reconnect = true;
                config.relay = relay;
            }
        }
        if let Some(ws) = parsed_ws {
            config.workspaces = ws;
        }
        Ok(())
    }) {
        return response;
    }
    st.app.note("daumhost", "设置已保存");
    if need_reconnect {
        st.app.sync_tunnel_from_config();
    }
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct ParallelBody {
    n: usize,
}

async fn post_parallel(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<ParallelBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if !(1..=16).contains(&body.n) {
        return err_400("同时运行的任务数须为 1 到 16 之间的整数");
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.parallel = body.n;
        Ok(())
    }) {
        return response;
    }
    st.app.scheduler.set_limit(body.n);
    st.app.note("daumhost", &format!("同时运行的任务数：{}", body.n));
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct BoolBody {
    on: bool,
}

async fn post_shell_enabled(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.shell.enabled = body.on;
        if !body.on {
            config.shell.yolo = false;
        }
        Ok(())
    }) {
        return response;
    }
    if !body.on {
        st.app.shell_approvals.clear();
    }
    st.app.note("shell", if body.on { "Shell 任务：已开启" } else { "Shell 任务：已关闭" });
    Json(st.app.ui_state_json()).into_response()
}

async fn post_shell_yolo(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        if body.on && (!st.app.admin || !config.shell.enabled) {
            return Err("YOLO requires an elevated administrator daumhost and shell enabled");
        }
        config.shell.yolo = body.on;
        Ok(())
    }) {
        return response;
    }
    st.app.note("shell", if body.on { "Shell 模式：YOLO" } else { "Shell 模式：auto" });
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct DecideBody {
    id: String,
    action: String,
}

async fn post_shell_decide(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<DecideBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if !matches!(body.action.as_str(), "once" | "remember" | "deny") {
        return err_400("invalid action");
    }
    let Some(pending) = st.app.shell_approvals.find(&body.id) else {
        return err_400("approval expired or invalid");
    };
    if body.action == "remember" {
        let rule = ShellRule {
            command: pending.command.clone(),
            cwd: pending.cwd.clone(),
        };
        if let Err(response) = change_config(&st.app, |config| {
            if !config.shell.rules.contains(&rule) {
                config.shell.rules.push(rule);
            }
            Ok(())
        }) {
            return response;
        }
    }
    if let Err(e) = st.app.shell_approvals.decide(&body.id, body.action.clone()) {
        return err_400(e);
    }
    let label = match body.action.as_str() {
        "once" => "允许这一次",
        "remember" => "总是允许",
        _ => "拒绝",
    };
    st.app.note("shell", &format!("Shell 请求已处理：{label}（{}）", pending.command));
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct IndexBody {
    index: usize,
}

async fn post_shell_remove(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<IndexBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        if body.index >= config.shell.rules.len() {
            return Err("rule no longer exists");
        }
        config.shell.rules.remove(body.index);
        Ok(())
    }) {
        return response;
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct ManageBody {
    mode: String,
}

async fn post_manage(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<ManageBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    let parsed = match ManageMode::parse(&body.mode) {
        Ok(m) => m,
        Err(e) => return err_400(e),
    };
    if let Err(response) = change_config(&st.app, |config| {
        config.manage = parsed;
        Ok(())
    }) {
        return response;
    }
    if parsed != ManageMode::Ask {
        st.app.manage_approvals.clear();
    }
    st.app.opened_folders.clear();
    let mode_zh = match parsed {
        ManageMode::Off => "不允许",
        ManageMode::Ask => "每次询问",
        ManageMode::Allow => "直接允许",
    };
    st.app.note("daumhost", &format!("服务器管理工作区：{mode_zh}"));
    Json(st.app.ui_state_json()).into_response()
}

async fn post_manage_decide(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<DecideBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if !matches!(body.action.as_str(), "allow" | "deny") {
        return err_400("action must be allow or deny");
    }
    if let Err(e) = st.app.manage_approvals.decide(&body.id, body.action) {
        return err_400(e);
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_clipboard(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.clipboard = body.on;
        Ok(())
    }) {
        return response;
    }
    st.app.note("daumhost", if body.on { "同步剪贴板：已开启" } else { "同步剪贴板：已关闭" });
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct ThemeBody {
    name: String,
}

async fn post_clip_ingest(
    State(st): State<UiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if body.len() > MAX_CLIP_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = if ct.starts_with("image/") {
        "image"
    } else {
        "text"
    };
    st.app.clip_in(kind, body.to_vec());
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn post_elevate(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    if let Err(e) = st.app.set_elevate(body.on) {
        return err_400(e);
    }
    st.app.note(
        "daumhost",
        if body.on {
            "开机自动提权：已开启"
        } else {
            "开机自动提权：已关闭"
        },
    );
    Json(st.app.ui_state_json()).into_response()
}

async fn post_theme(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<ThemeBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if !matches!(body.name.as_str(), "plum" | "cream" | "teal") {
        return err_400("name must be plum, cream or teal");
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.theme = body.name;
        Ok(())
    }) {
        return response;
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_autostart(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.autostart = body.on;
        Ok(())
    }) {
        return response;
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_shortcut(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.shortcut = body.on;
        Ok(())
    }) {
        return response;
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_autoupdate(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<BoolBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.auto_update = body.on;
        Ok(())
    }) {
        return response;
    }
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_rest_on(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.rest = true;
        Ok(())
    }) {
        return response;
    }
    st.app.sync_keep_awake();
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

async fn post_rest_off(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    if let Err(response) = change_config(&st.app, |config| {
        config.rest = false;
        Ok(())
    }) {
        return response;
    }
    st.app.sync_keep_awake();
    st.app.broadcast_state();
    Json(st.app.ui_state_json()).into_response()
}

#[derive(Deserialize)]
struct RevealBody {
    path: String,
    #[serde(default)]
    show: bool,
}

async fn post_reveal(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<RevealBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    let p = PathBuf::from(&body.path);
    let Ok(p_canon) = std::fs::canonicalize(&p) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let p_clean = strip_verbatim_prefix(&p_canon);
    let keep_ok = std::fs::canonicalize(&st.app.keep_dir)
        .map(|k| within_path(&p_clean, &strip_verbatim_prefix(&k)))
        .unwrap_or(false);
    let log_ok = std::fs::canonicalize(&st.app.log_path)
        .map(|l| daumhost_core::workspace::same_path(&p_clean, &strip_verbatim_prefix(&l)))
        .unwrap_or(false);
    if !keep_ok && !log_ok {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(e) = st.app.platform.reveal_path(&p_clean, body.show) {
        return err_400(format!("无法打开本地文件：{e}"));
    }
    Json(st.app.ui_state_json()).into_response()
}

async fn post_quit(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    st.app.runtime.write().unwrap().quitting = true;
    if let Some(ref sup) = *st.app.tunnel.lock().unwrap() {
        sup.stop();
    }
    if let Some(ref rsup) = *st.app.relay.lock().unwrap() {
        rsup.stop();
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        std::process::exit(0);
    });
    Json(serde_json::json!({ "ok": true })).into_response()
}


async fn post_relay_ping(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    let sup = st.app.relay.lock().unwrap().clone();
    let Some(sup) = sup else {
        return err_400("relay supervisor not running");
    };
    match sup.ping_cloud().await {
        Ok(server_at) => Json(serde_json::json!({ "ok": true, "server_at": server_at })).into_response(),
        Err(e) => err_400(e),
    }
}

async fn post_relay_peers(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    let sup = st.app.relay.lock().unwrap().clone();
    let Some(sup) = sup else {
        return err_400("relay supervisor not running");
    };
    match sup.fetch_peers().await {
        Ok(peers) => Json(serde_json::json!({ "ok": true, "peers": peers })).into_response(),
        Err(e) => err_400(e),
    }
}

#[derive(Deserialize)]
struct UpdateChannelBody {
    channel: String,
}

async fn post_update_channel(
    State(st): State<UiState>,
    headers: HeaderMap,
    Json(body): Json<UpdateChannelBody>,
) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    let parsed = match daumhost_core::update::UpdateChannel::parse(&body.channel) {
        Ok(ch) => ch,
        Err(e) => return err_400(e),
    };
    match st.app.set_update_channel(parsed) {
        Ok(()) => Json(st.app.ui_state_json()).into_response(),
        Err(daumhost_core::error::CoreError::Io(_) | daumhost_core::error::CoreError::Json(_)) => config_save_failed(),
        Err(e) => err_400(e),
    }
}

async fn post_update_check(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, false) {
        return c.into_response();
    }
    match st.app.check_for_updates().await {
        Ok(_) => Json(st.app.ui_state_json()).into_response(),
        Err(e) => err_400(e),
    }
}

async fn post_update_apply(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    // The desktop can reload while an update runs. A disconnected HTTP client must not cancel it.
    let app = st.app.clone();
    match tokio::spawn(async move { app.apply_pending_update(false).await }).await {
        Ok(Ok(outcome)) => Json(serde_json::json!({
            "ok": !outcome.rolled_back,
            "outcome": outcome,
            "state": st.app.ui_state_json(),
        }))
        .into_response(),
        Ok(Err(e)) => {
            let state = st.app.ui_state_json();
            if state["update"]["state"] == "recovery_required" {
                Json(serde_json::json!({
                    "ok": false,
                    "recovery_required": true,
                    "error": e.to_string(),
                    "state": state,
                })).into_response()
            } else {
                err_400(e)
            }
        }
        Err(e) => err_400(format!("更新任务异常结束：{e}")),
    }
}

async fn post_update_rollback(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    match st.app.rollback_update() {
        Ok(ver) => Json(serde_json::json!({
            "ok": true,
            "version": ver,
            "state": st.app.ui_state_json(),
        }))
        .into_response(),
        Err(e) => err_400(e),
    }
}

async fn post_update_restart(State(st): State<UiState>, headers: HeaderMap) -> Response {
    if let Err(c) = check_post_guard(&headers, &st.app, true) {
        return c.into_response();
    }
    let desktop_updated = match st.app.begin_update_restart() {
        Ok(updated) => updated,
        Err(e) => return err_400(e),
    };
    if let Some(ref sup) = *st.app.tunnel.lock().unwrap() {
        sup.stop();
    }
    if let Some(ref rsup) = *st.app.relay.lock().unwrap() {
        rsup.stop();
    }
    let supervised = std::env::var("DAUMHOST_SUPERVISED").ok().as_deref() == Some("1");
    let install_dir = std::env::var("DAUMHOST_UPDATE_INSTALL_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| st.app.root_dir.clone());
    let exe_name = if cfg!(windows) { "daumhostd.exe" } else { "daumhostd" };
    let updated_bin = install_dir.join(exe_name);
    let target_exe = if updated_bin.exists() {
        updated_bin
    } else {
        std::env::current_exe().unwrap_or(updated_bin)
    };
    let exit_code = if desktop_updated { 43 } else { 42 };
    let args: Vec<String> = std::env::args().skip(1).collect();

    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        if supervised {
            // 42: respawn daumhostd only; 43: relaunch updated daumhost-desktop (and daumhostd)
            std::process::exit(exit_code);
        } else {
            let mut cmd = std::process::Command::new(&target_exe);
            cmd.args(&args).env("DAUMHOST_RESTART_DELAY_MS", "400");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let _ = cmd.spawn();
            std::process::exit(0);
        }
    });
    Json(serde_json::json!({ "ok": true, "restarting": true, "supervised": supervised })).into_response()
}

fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}
