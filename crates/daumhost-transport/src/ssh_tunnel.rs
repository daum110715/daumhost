use daumhost_core::config::SshConfig;
use daumhost_core::protocol::{DEFAULT_WORKER_PORT, TUNNEL_PORTS};
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const VIA_RETRY_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const VIA_CONNECT_TIMEOUT: Duration = Duration::from_secs(25);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelState {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(rename = "retryAt", skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Default for TunnelState {
    fn default() -> Self {
        Self {
            state: "off".into(),
            port: None,
            since: None,
            retry_at: None,
            wait: None,
            message: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum TunnelEvent {
    StateChanged(TunnelState),
    Log { kind: String, text: String },
    Up { port: u16 },
}

pub enum TunnelControl {
    Update { ssh: SshConfig, paused: bool },
    Reconnect,
    Stop,
}

pub struct SshTunnelSupervisor {
    worker_port: u16,
    state: Arc<Mutex<TunnelState>>,
    tx: mpsc::UnboundedSender<TunnelControl>,
}

impl SshTunnelSupervisor {
    pub fn spawn(
        worker_port: u16,
        initial_ssh: SshConfig,
        initial_paused: bool,
        events: mpsc::UnboundedSender<TunnelEvent>,
    ) -> Self {
        let state = Arc::new(Mutex::new(TunnelState::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let st_clone = state.clone();
        tokio::spawn(run_loop(
            worker_port,
            initial_ssh,
            initial_paused,
            st_clone,
            rx,
            events,
        ));
        Self {
            worker_port,
            state,
            tx,
        }
    }

    pub fn current_state(&self) -> TunnelState {
        self.state.lock().unwrap().clone()
    }

    pub fn update(&self, ssh: SshConfig, paused: bool) {
        let _ = self.tx.send(TunnelControl::Update { ssh, paused });
    }

    pub fn reconnect(&self) {
        let _ = self.tx.send(TunnelControl::Reconnect);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(TunnelControl::Stop);
    }

    pub fn worker_port(&self) -> u16 {
        self.worker_port
    }
}

fn is_ssh_debug_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("debug:")
        || t.starts_with("debug1:")
        || t.starts_with("debug2:")
        || t.starts_with("debug3:")
}

fn via_host(via: &str) -> String {
    reqwest::Url::parse(via)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_default()
}

async fn run_loop(
    worker_port: u16,
    mut ssh: SshConfig,
    mut paused: bool,
    shared_state: Arc<Mutex<TunnelState>>,
    mut ctrl_rx: mpsc::UnboundedReceiver<TunnelControl>,
    events: mpsc::UnboundedSender<TunnelEvent>,
) {
    let ports: Vec<u16> = TUNNEL_PORTS.collect();
    let mut slot: usize = 0;
    let mut tries: u32 = 0;
    let mut via_failed_at: Option<Instant> = None;

    let set_state = |st: TunnelState| {
        *shared_state.lock().unwrap() = st.clone();
        let _ = events.send(TunnelEvent::StateChanged(st));
    };

    loop {
        if paused {
            set_state(TunnelState {
                state: "off".into(),
                ..Default::default()
            });
            match ctrl_rx.recv().await {
                Some(TunnelControl::Update { ssh: s, paused: p }) => {
                    if s.via != ssh.via {
                        via_failed_at = None;
                    }
                    ssh = s;
                    paused = p;
                    tries = 0;
                }
                Some(TunnelControl::Reconnect) => tries = 0,
                Some(TunnelControl::Stop) | None => break,
            }
            continue;
        }

        if ssh.target.trim().is_empty() {
            set_state(TunnelState {
                state: "unset".into(),
                ..Default::default()
            });
            match ctrl_rx.recv().await {
                Some(TunnelControl::Update { ssh: s, paused: p }) => {
                    if s.via != ssh.via {
                        via_failed_at = None;
                    }
                    ssh = s;
                    paused = p;
                    tries = 0;
                }
                Some(TunnelControl::Reconnect) => tries = 0,
                Some(TunnelControl::Stop) | None => break,
            }
            continue;
        }

        let remote_port = ports[slot % ports.len()];
        let use_via = !ssh.via.is_empty()
            && via_failed_at
                .map(|t| t.elapsed() >= VIA_RETRY_COOLDOWN)
                .unwrap_or(true);

        let mut args = vec![
            "-N".into(),
            "-v".into(),
            "-T".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=15".into(),
            "-o".into(),
            "ExitOnForwardFailure=yes".into(),
            "-o".into(),
            "ServerAliveInterval=15".into(),
            "-o".into(),
            "ServerAliveCountMax=3".into(),
        ];
        if !ssh.port.is_empty() {
            args.push("-p".into());
            args.push(ssh.port.clone());
        }
        if use_via {
            if let Ok(exe) = std::env::current_exe() {
                let exe_str = exe.display().to_string().replace('\\', "/");
                args.push("-o".into());
                args.push(format!("ProxyCommand=\"{exe_str}\" via {}", ssh.via));
            }
        }
        args.push("-R".into());
        args.push(format!("{remote_port}:127.0.0.1:{worker_port}"));
        args.push(ssh.target.clone());

        let _ = events.send(TunnelEvent::Log {
            kind: "tunnel".into(),
            text: format!(
                "正在连接服务器：ssh {}{}{}，服务器端端口 {remote_port}",
                ssh.target,
                if ssh.port.is_empty() {
                    String::new()
                } else {
                    format!(" -p {}", ssh.port)
                },
                if use_via {
                    format!("，经由 {}", via_host(&ssh.via))
                } else {
                    String::new()
                }
            ),
        });

        set_state(TunnelState {
            state: "connecting".into(),
            port: Some(remote_port),
            ..Default::default()
        });

        let mut cmd = Command::new("ssh");
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                set_state(TunnelState {
                    state: "auth".into(),
                    message: Some(format!("no ssh on this machine: {e}")),
                    ..Default::default()
                });
                match ctrl_rx.recv().await {
                    Some(TunnelControl::Update { ssh: s, paused: p }) => {
                        if s.via != ssh.via {
                            via_failed_at = None;
                        }
                        ssh = s;
                        paused = p;
                        tries = 0;
                    }
                    Some(TunnelControl::Reconnect) => tries = 0,
                    Some(TunnelControl::Stop) | None => break,
                }
                continue;
            }
        };

        let stderr = child.stderr.take();
        let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
        if let Some(err_stream) = stderr {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let _ = line_tx.send(line.trim_end().to_string());
                    line.clear();
                }
            });
        }

        let mut was_up = false;
        let mut err_lines: Vec<String> = Vec::new();
        let (_stop_tx, _stop_rx) = watch::channel(false);
        let connect_deadline = tokio::time::sleep(if use_via {
            VIA_CONNECT_TIMEOUT
        } else {
            Duration::from_secs(10)
        });
        tokio::pin!(connect_deadline);

        let mut interrupted = false;
        let mut stop_requested = false;

        loop {
            tokio::select! {
                Some(line) = line_rx.recv() => {
                    if !is_ssh_debug_line(&line) {
                        let _ = events.send(TunnelEvent::Log { kind: "ssh".into(), text: line.clone() });
                    }
                    let lower = line.to_lowercase();
                    if !was_up && (lower.contains("remote forward success") || lower.contains("forwarding_success")) {
                        was_up = true;
                        tries = 0;
                        if use_via {
                            via_failed_at = None;
                        }
                        set_state(TunnelState {
                            state: "up".into(),
                            port: Some(remote_port),
                            since: Some(now_ms()),
                            ..Default::default()
                        });
                        let _ = events.send(TunnelEvent::Log {
                            kind: "tunnel".into(),
                            text: format!("隧道已建立：服务器的 127.0.0.1:{remote_port} 已连接到本机的任务服务"),
                        });
                        let _ = events.send(TunnelEvent::Up { port: remote_port });
                    }
                    err_lines.push(line);
                    if err_lines.len() > 60 {
                        err_lines.remove(0);
                    }
                }
                _ = &mut connect_deadline, if !was_up => {
                    if use_via {
                        let _ = child.kill().await;
                        break;
                    } else {
                        was_up = true;
                        tries = 0;
                        set_state(TunnelState {
                            state: "up".into(),
                            port: Some(remote_port),
                            since: Some(now_ms()),
                            ..Default::default()
                        });
                        let _ = events.send(TunnelEvent::Log {
                            kind: "tunnel".into(),
                            text: format!("隧道已建立：服务器的 127.0.0.1:{remote_port} 已连接到本机的任务服务"),
                        });
                        let _ = events.send(TunnelEvent::Up { port: remote_port });
                    }
                }
                _ = child.wait() => {
                    // Drain any remaining stderr lines buffered by the reader task.
                    while let Ok(line) = line_rx.try_recv() {
                        if !is_ssh_debug_line(&line) {
                            let _ = events.send(TunnelEvent::Log { kind: "ssh".into(), text: line.clone() });
                        }
                        err_lines.push(line);
                        if err_lines.len() > 60 {
                            err_lines.remove(0);
                        }
                    }
                    break;
                }
                ctrl = ctrl_rx.recv() => {
                    let _ = child.kill().await;
                    interrupted = true;
                    match ctrl {
                        Some(TunnelControl::Update { ssh: s, paused: p }) => {
                            if s.via != ssh.via {
                                via_failed_at = None;
                            }
                            ssh = s;
                            paused = p;
                            tries = 0;
                        }
                        Some(TunnelControl::Reconnect) => tries = 0,
                        Some(TunnelControl::Stop) | None => {
                            stop_requested = true;
                        }
                    }
                    break;
                }
            }
        }

        if stop_requested {
            break;
        }
        if interrupted {
            continue;
        }

        let joined = err_lines.join("\n");
        let lower = joined.to_lowercase();
        let said = err_lines
            .iter()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty()
                    && !is_ssh_debug_line(t)
                    && !t.starts_with("OpenSSH")
                    && !t.starts_with("Authenticated")
                    && !t.starts_with("Transferred")
                    && !t.starts_with("Bytes per")
            })
            .rev()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" ");

        if lower.contains("permission denied")
            || lower.contains("host key verification failed")
            || lower.contains("could not resolve hostname")
            || lower.contains("enoent")
        {
            set_state(TunnelState {
                state: "auth".into(),
                message: Some(said.clone()),
                ..Default::default()
            });
            let _ = events.send(TunnelEvent::Log {
                kind: "tunnel".into(),
                text: format!("无法登录服务器：{said}"),
            });
            match ctrl_rx.recv().await {
                Some(TunnelControl::Update { ssh: s, paused: p }) => {
                    if s.via != ssh.via {
                        via_failed_at = None;
                    }
                    ssh = s;
                    paused = p;
                    tries = 0;
                }
                Some(TunnelControl::Reconnect) => tries = 0,
                Some(TunnelControl::Stop) | None => break,
            }
            continue;
        }

        if use_via && !was_up {
            via_failed_at = Some(Instant::now());
            set_state(TunnelState {
                state: "retry".into(),
                retry_at: Some(now_ms() + 500),
                wait: Some(500),
                message: Some(said.clone()),
                ..Default::default()
            });
            let _ = events.send(TunnelEvent::Log {
                kind: "tunnel".into(),
                text: format!(
                    "经由 {} 没有连通{}，改为直接连接服务器（10 分钟后再试经由）",
                    via_host(&ssh.via),
                    if said.is_empty() { String::new() } else { format!("（{said}）") }
                ),
            });
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }

        let held = lower.contains("remote port forwarding failed");
        if held {
            slot += 1;
        }
        let wait_ms: u64 = if held {
            500
        } else {
            (2000u64 * (1u64 << tries.min(4))).min(30_000)
        };
        tries += 1;
        set_state(TunnelState {
            state: "retry".into(),
            retry_at: Some(now_ms() + wait_ms as i64),
            wait: Some(wait_ms),
            message: Some(said.clone()),
            ..Default::default()
        });
        let _ = events.send(TunnelEvent::Log {
            kind: "tunnel".into(),
            text: if held {
                format!("服务器端端口 {remote_port} 被占用，改用下一个端口")
            } else {
                format!("隧道已断开，{} 秒后重新连接", wait_ms / 1000)
            },
        });

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
            ctrl = ctrl_rx.recv() => {
                match ctrl {
                    Some(TunnelControl::Update { ssh: s, paused: p }) => {
                        if s.via != ssh.via {
                            via_failed_at = None;
                        }
                        ssh = s;
                        paused = p;
                        tries = 0;
                    }
                    Some(TunnelControl::Reconnect) => tries = 0,
                    Some(TunnelControl::Stop) | None => break,
                }
            }
        }
    }
}

pub fn default_worker_port() -> u16 {
    DEFAULT_WORKER_PORT
}
