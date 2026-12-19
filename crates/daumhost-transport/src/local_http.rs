use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use daumhost_core::error::CoreError;
use daumhost_core::protocol::{
    BrowseReply, BrowseRequest, ClipSetReply, ClipSetRequest, JobReply, JobRequest, PowerReply,
    PowerRequest, StreamEvent, WorkspaceChangeReply, WorkspaceChangeRequest,
    MAX_CLIP_BODY_BYTES, MAX_JOB_BODY_COMPRESSED, MAX_JOB_BODY_DECOMPRESSED, PROTOCOL_HEADER,
    PROTOCOL_VERSION,
};
use daumhost_core::session::{ControlService, SessionDirection, SessionId, SessionInfo, SessionManager};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures_util::StreamExt;
use serde::Serialize;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;

#[derive(Clone)]
struct TransportState {
    service: Arc<dyn ControlService>,
    sessions: SessionManager,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn check_local_protocol(headers: &HeaderMap) -> Result<(), StatusCode> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    let proto = headers
        .get(PROTOCOL_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !matches!(host, "127.0.0.1" | "localhost") || proto != PROTOCOL_VERSION.to_string() {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

fn make_session(transport: &str) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(),
        transport: transport.to_string(),
        peer_device: None,
        direction: SessionDirection::Inbound,
        remote_addr: Some("127.0.0.1".into()),
        established_at_ms: now_ms(),
    }
}

/// Builds the Protocol v2 HTTP/NDJSON router bound to `127.0.0.1:<worker_port>`.
/// Completely decoupled from SSH: any tunnel or local caller reaching this port speaks Protocol v2.
pub fn build_worker_router(service: Arc<dyn ControlService>, sessions: SessionManager) -> Router {
    let state = TransportState { service, sessions };
    Router::new()
        .route("/hello", get(handle_hello))
        .route("/job", post(handle_job))
        .route("/workspace", post(handle_workspace))
        .route("/browse", post(handle_browse))
        .route("/clip", post(handle_clip))
        .route("/power", post(handle_power))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(state)
}

pub async fn serve_local_http(
    port: u16,
    service: Arc<dyn ControlService>,
    sessions: SessionManager,
) -> std::io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let router = build_worker_router(service, sessions);
    axum::serve(listener, router).await
}

async fn handle_hello(State(st): State<TransportState>, headers: HeaderMap) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    let session = make_session("local-http");
    let resp = st.service.hello(&session).await;
    Json(resp).into_response()
}

async fn handle_power(
    State(st): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    if body.len() > 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let session = make_session("local-http");
    let hello = st.service.hello(&session).await;
    if !hello.accepting {
        return (StatusCode::SERVICE_UNAVAILABLE, "daumhost paused").into_response();
    }
    let req: PowerRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(PowerReply {
                ok: false,
                action: None,
                idle: None,
                in_secs: None,
                error: Some(e.to_string()),
            })
            .into_response();
        }
    };
    match st.service.power_action(&session, req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(CoreError::Paused(msg)) => (StatusCode::SERVICE_UNAVAILABLE, msg).into_response(),
        Err(e) => Json(PowerReply {
            ok: false,
            action: None,
            idle: None,
            in_secs: None,
            error: Some(e.to_string()),
        })
        .into_response(),
    }
}

async fn handle_clip(
    State(st): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    if body.len() > MAX_CLIP_BODY_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let session = make_session("local-http");
    let hello = st.service.hello(&session).await;
    if !hello.accepting {
        return (StatusCode::SERVICE_UNAVAILABLE, "daumhost paused").into_response();
    }
    let req: ClipSetRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(ClipSetReply {
                ok: false,
                kind: None,
                size: None,
                error: Some(e.to_string()),
            })
            .into_response();
        }
    };
    match st.service.set_clipboard(&session, req).await {
        Ok(reply) => Json(reply).into_response(),
        Err(CoreError::Paused(msg)) => (StatusCode::SERVICE_UNAVAILABLE, msg).into_response(),
        Err(e) => Json(ClipSetReply {
            ok: false,
            kind: None,
            size: None,
            error: Some(e.to_string()),
        })
        .into_response(),
    }
}

async fn handle_workspace(
    State(st): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    if body.len() > 1024 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let req: WorkspaceChangeRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(WorkspaceChangeReply {
                ok: false,
                action: None,
                workspace: None,
                imported: vec![],
                created: None,
                error: Some(e.to_string()),
            })
            .into_response();
        }
    };
    let wants_ndjson = headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("application/x-ndjson"))
        .unwrap_or(false);
    let session = make_session("local-http");
    let hello = st.service.hello(&session).await;
    if !hello.accepting {
        return (StatusCode::SERVICE_UNAVAILABLE, "daumhost paused").into_response();
    }
    let sid = st.sessions.open(session.clone());
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = watch::channel(false);

    let service = st.service.clone();
    let sessions = st.sessions.clone();
    tokio::spawn(async move {
        let reply = match service
            .change_workspace(&session, req, ev_tx.clone(), cancel_rx)
            .await
        {
            Ok(r) => r,
            Err(e) => WorkspaceChangeReply {
                ok: false,
                action: None,
                workspace: None,
                imported: vec![],
                created: None,
                error: Some(e.to_string()),
            },
        };
        let _ = ev_tx.send(StreamEvent::Done { reply });
        sessions.close(&sid);
    });

    if wants_ndjson {
        ndjson_response(ev_rx, cancel_tx)
    } else {
        let mut rx = ev_rx;
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Done { reply } = ev {
                return Json(reply).into_response();
            }
        }
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}

async fn handle_browse(
    State(st): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    if body.len() > 1024 * 1024 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let req: BrowseRequest = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(BrowseReply {
                ok: false,
                path: None,
                entries: vec![],
                more: 0,
                error: Some(e.to_string()),
            })
            .into_response();
        }
    };
    let wants_ndjson = headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("application/x-ndjson"))
        .unwrap_or(false);
    let session = make_session("local-http");
    let hello = st.service.hello(&session).await;
    if !hello.accepting {
        return (StatusCode::SERVICE_UNAVAILABLE, "daumhost paused").into_response();
    }
    let sid = st.sessions.open(session.clone());
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = watch::channel(false);

    let service = st.service.clone();
    let sessions = st.sessions.clone();
    tokio::spawn(async move {
        let reply = match service
            .browse_folder(&session, req, ev_tx.clone(), cancel_rx)
            .await
        {
            Ok(r) => r,
            Err(e) => BrowseReply {
                ok: false,
                path: None,
                entries: vec![],
                more: 0,
                error: Some(e.to_string()),
            },
        };
        let _ = ev_tx.send(StreamEvent::Done { reply });
        sessions.close(&sid);
    });

    if wants_ndjson {
        ndjson_response(ev_rx, cancel_tx)
    } else {
        let mut rx = ev_rx;
        while let Some(ev) = rx.recv().await {
            if let StreamEvent::Done { reply } = ev {
                return Json(reply).into_response();
            }
        }
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    }
}

async fn handle_job(
    State(st): State<TransportState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(code) = check_local_protocol(&headers) {
        return code.into_response();
    }
    if body.len() > MAX_JOB_BODY_COMPRESSED {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let is_gzip = headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("gzip"))
        .unwrap_or(false);
    let raw = if is_gzip {
        let mut decoder = GzDecoder::new(&body[..]).take((MAX_JOB_BODY_DECOMPRESSED + 1) as u64);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_err() || out.len() > MAX_JOB_BODY_DECOMPRESSED {
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            let (cancel_tx, _) = watch::channel(false);
            let _ = ev_tx.send(StreamEvent::Done {
                reply: JobReply {
                    ok: false,
                    code: None,
                    log: "invalid or oversized gzip payload\n".into(),
                    files: Default::default(),
                },
            });
            return gzip_ndjson_response(ev_rx, cancel_tx);
        }
        out
    } else {
        body.to_vec()
    };

    let req: JobRequest = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(e) => {
            let (ev_tx, ev_rx) = mpsc::unbounded_channel();
            let (cancel_tx, _) = watch::channel(false);
            let _ = ev_tx.send(StreamEvent::Done {
                reply: JobReply {
                    ok: false,
                    code: None,
                    log: format!("invalid job payload: {e}\n"),
                    files: Default::default(),
                },
            });
            return gzip_ndjson_response(ev_rx, cancel_tx);
        }
    };

    let session = make_session("local-http");
    let hello = st.service.hello(&session).await;
    if !hello.accepting {
        return (StatusCode::SERVICE_UNAVAILABLE, "daumhost paused").into_response();
    }
    if hello.queued >= daumhost_core::protocol::MAX_QUEUE_LEN {
        return (StatusCode::TOO_MANY_REQUESTS, "queue full").into_response();
    }

    let sid = st.sessions.open(session.clone());
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = watch::channel(false);

    let service = st.service.clone();
    let sessions = st.sessions.clone();
    tokio::spawn(async move {
        let reply = match service.run_job(&session, req, ev_tx.clone(), cancel_rx).await {
            Ok(r) => r,
            Err(e) => JobReply {
                ok: false,
                code: None,
                log: format!("{e}\n"),
                files: Default::default(),
            },
        };
        let _ = ev_tx.send(StreamEvent::Done { reply });
        sessions.close(&sid);
    });

    gzip_ndjson_response(ev_rx, cancel_tx)
}

struct CancelOnDrop(watch::Sender<bool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

fn ndjson_response<T: Serialize + Send + 'static>(
    rx: mpsc::UnboundedReceiver<StreamEvent<T>>,
    cancel_tx: watch::Sender<bool>,
) -> Response {
    let guard = Arc::new(CancelOnDrop(cancel_tx));
    let stream = UnboundedReceiverStream::new(rx).map(move |ev| {
        let _keep = &guard;
        let mut line = serde_json::to_string(&ev).unwrap_or_default();
        line.push('\n');
        Ok::<Bytes, std::io::Error>(Bytes::from(line))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/x-ndjson")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn gzip_ndjson_response<T: Serialize + Send + 'static>(
    rx: mpsc::UnboundedReceiver<StreamEvent<T>>,
    cancel_tx: watch::Sender<bool>,
) -> Response {
    let guard = Arc::new(CancelOnDrop(cancel_tx));
    let stream = UnboundedReceiverStream::new(rx).map(move |ev| {
        let _keep = &guard;
        let mut line = serde_json::to_string(&ev).unwrap_or_default();
        line.push('\n');
        // Each NDJSON line is emitted as an independent valid gzip member (concatenated gzip stream,
        // supported by Node zlib / Go compress/gzip / standard gunzip) for instant streaming flush.
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        let _ = encoder.write_all(line.as_bytes());
        let compressed = encoder.finish().unwrap_or_default();
        Ok::<Bytes, std::io::Error>(Bytes::from(compressed))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/x-ndjson")
        .header("content-encoding", "gzip")
        .body(Body::from_stream(stream))
        .unwrap()
}
