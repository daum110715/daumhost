use async_trait::async_trait;
use base64::Engine;
use chrono::Local;
use daumhost_core::approval::{
    matches_shell_rule, new_manage_pending, new_shell_pending, shell_mode, strip_verbatim_prefix,
    validate_shell_request, ApprovalQueue, ManagePendingItem, OpenedFolders, ShellPendingItem,
};
use daumhost_core::config::{AppConfig, ManageMode, WorkspaceEntry};
use daumhost_core::device::{DeviceDescriptor, DeviceId, DeviceIdentity, DeviceRegistry, DeviceRole};
use daumhost_core::update::{apply_github_update, check_github_releases, has_recovery_required, has_rollback_backup, restore_desktop_alias, rollback_last_update, validate_rollback_target, UpdateApplyOutcome, UpdateCandidate, UpdateProgress, DEFAULT_GITHUB_API, DEFAULT_GITHUB_REPO};
use daumhost_core::error::{CoreError, CoreResult};
use daumhost_core::protocol::{
    BrowseReply, BrowseRequest, ClipSetReply, ClipSetRequest, HelloResponse, JobReply, JobRequest,
    PowerReply, PowerRequest, RunningJobSummary, StreamEvent, WorkspaceChangeReply,
    WorkspaceChangeRequest, WorkspaceChangeSummary, FEATURES, MAX_CLIP_BYTES, PROTOCOL_VERSION,
};
use daumhost_core::scheduler::JobScheduler;
use daumhost_core::session::{ControlService, SessionInfo, SessionManager};
use daumhost_core::workspace::{
    adopt_legacy_env, collect_outputs_default, command_of, fill_vars, full_path, is_valid_env_key,
    is_valid_name, list_folder, missing_env, natural_cmp, offer_workspaces, plan_workspace_change,
    resolve_workspaces, same_path, uploadable, within_path,
};
use daumhost_platform::{PlatformAdapter, TelemetrySnapshot};
use daumhost_transport::relay::{RelayEvent, RelayPeer, RelaySupervisor, TransportStatus};
use daumhost_transport::ssh_tunnel::{SshTunnelSupervisor, TunnelEvent, TunnelState};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc, watch};

const SCREEN_IDLE_SECS: u64 = 60;
const HIBERNATE_IDLE_SECS: u64 = 300;
const HIBERNATE_DELAY_SECS: u64 = 5;
const REST_QUIET_MS: i64 = 30 * 60 * 1000;
const CLIP_DEBOUNCE_MS: u64 = 600;
const CLIP_RETRY_SECS: u64 = 15;
const CLIP_MAX_TRIES: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipLast {
    pub way: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: usize,
    pub at: i64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub again: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipGoing {
    pub way: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: usize,
    pub sent: usize,
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct ClipOutboxItem {
    pub kind: String,
    pub data: Vec<u8>,
    pub digest: String,
    pub tries: u32,
}

#[derive(Debug, Clone)]
struct TrayTell {
    key: String,
    at: i64,
    title: String,
    text: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedLine {
    pub n: u64,
    pub t: i64,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveJobView {
    pub id: u64,
    pub kind: String,
    pub what: String,
    pub started: i64,
    pub n: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedJobView {
    pub id: u64,
    pub kind: String,
    pub what: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishedJobView {
    pub id: u64,
    pub what: String,
    pub started: i64,
    pub ms: u64,
    pub ok: bool,
    pub files: Vec<String>,
    pub paths: Vec<String>,
    pub tail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineHistory {
    pub t: i64,
    pub cpu: Vec<f64>,
    pub mem: Vec<f64>,
    pub gpu: Option<Vec<f64>>,
    #[serde(rename = "cpuName")]
    pub cpu_name: String,
    pub cores: usize,
    #[serde(rename = "memTotal")]
    pub mem_total: u64,
    #[serde(rename = "gpuName")]
    pub gpu_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfFile {
    pub url: Option<String>,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelfGroup {
    pub name: String,
    pub at: i64,
    pub ms: Option<u64>,
    pub what: String,
    pub files: Vec<ShelfFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateRuntimeState {
    pub state: String,
    pub at: Option<i64>,
    pub message: String,
    pub available: Option<UpdateCandidate>,
    pub rollback_version: Option<String>,
    pub pending_version: Option<String>,
    pub progress: Option<UpdateProgress>,
}

pub struct RuntimeState {
    pub config: AppConfig,
    pub feed_seq: u64,
    pub feed: VecDeque<FeedLine>,
    pub running_ui: HashMap<u64, ActiveJobView>,
    pub queued_ui: HashMap<u64, QueuedJobView>,
    pub jobs_history: VecDeque<FinishedJobView>,
    pub today_date: String,
    pub today_done: u64,
    pub today_failed: u64,
    pub machine: MachineHistory,
    pub shelf: Vec<ShelfGroup>,
    pub worker_error: Option<String>,
    pub quitting: bool,
    pub update: UpdateRuntimeState,
    pub clip_last: Option<ClipLast>,
    pub clip_going: Option<ClipGoing>,
    pub clip_outbox: Option<ClipOutboxItem>,
    pub clip_have: Option<String>,
    pub clip_sending: bool,
    pub clip_seq: u64,
    pub telemetry_started: bool,
    pub tray_again: bool,
    pub desktop_updated: bool,
}

pub struct DaemonApp {
    #[allow(dead_code)]
    pub root_dir: PathBuf,
    #[allow(dead_code)]
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub no_elevate_path: PathBuf,
    pub jobs_dir: PathBuf,
    pub keep_dir: PathBuf,
    pub web_dist: Mutex<Option<PathBuf>>,
    pub shell_token: String,
    pub boot_id: String,
    exe_at: Option<i64>,
    update_lock: tokio::sync::Mutex<()>,
    pub device_id: DeviceId,
    pub identity: DeviceIdentity,
    pub admin: bool,
    pub platform: Arc<dyn PlatformAdapter>,
    pub scheduler: JobScheduler,
    pub sessions: SessionManager,
    pub devices: DeviceRegistry,
    pub shell_approvals: Arc<ApprovalQueue<ShellPendingItem, String>>,
    pub manage_approvals: Arc<ApprovalQueue<ManagePendingItem, String>>,
    pub opened_folders: OpenedFolders,
    pub tunnel: Mutex<Option<SshTunnelSupervisor>>,
    pub relay: Mutex<Option<RelaySupervisor>>,
    pub runtime: RwLock<RuntimeState>,
    pub sse_tx: broadcast::Sender<String>,
    self_ref: OnceLock<Weak<DaemonApp>>,
    sse_pending: AtomicBool,
    keep_awake_on: AtomicBool,
    last_busy_ms: AtomicI64,
    asking: Mutex<Option<TrayTell>>,
    told_ids: Mutex<HashSet<String>>,
}

impl DaemonApp {
    pub fn new(
        root_dir: PathBuf,
        data_dir: PathBuf,
        platform: Arc<dyn PlatformAdapter>,
    ) -> Arc<Self> {
        let _ = fs::create_dir_all(&data_dir);
        let config_path = data_dir.join("config.json");
        let log_path = data_dir.join("daumhost.log");
        let no_elevate_path = data_dir.join("no-elevate");
        let jobs_dir = data_dir.join("jobs");
        let keep_dir = data_dir.join("out");
        let _ = fs::remove_dir_all(&jobs_dir);
        let _ = fs::create_dir_all(&jobs_dir);
        let _ = fs::create_dir_all(&keep_dir);

        let mut config = AppConfig::load(&config_path);
        let device_id = match config.device_id.clone() {
            Some(id) if !id.is_empty() => DeviceId(id),
            _ => {
                let id = DeviceId::generate();
                config.device_id = Some(id.0.clone());
                let _ = config.save(&config_path);
                id
            }
        };

        let identity = DeviceIdentity::load_or_generate(&data_dir.join("device_key.json"))
            .unwrap_or_else(|_| DeviceIdentity::generate());
        let rollback_version = has_rollback_backup(&data_dir);
        let recovery_required = has_recovery_required(&data_dir);
        let admin = platform.is_administrator();
        let initial_sample = platform.sample_telemetry();
        let scheduler = JobScheduler::new(config.normalized_parallel());
        scheduler.set_accepting(!config.paused);

        let devices = DeviceRegistry::new();
        devices.upsert(DeviceDescriptor {
            id: device_id.clone(),
            name: hostname_fallback(),
            platform: platform.platform_id().into(),
            role: DeviceRole::Worker,
            protocol: PROTOCOL_VERSION,
            features: FEATURES.iter().map(|s| s.to_string()).collect(),
            transport_kind: "local-http".into(),
            online: true,
            last_seen_ms: now_ms(),
        });

        let (sse_tx, _) = broadcast::channel(256);
        let today_date = Local::now().format("%Y-%m-%d").to_string();

        let app = Arc::new(Self {
            root_dir,
            data_dir,
            config_path,
            log_path,
            no_elevate_path,
            jobs_dir,
            keep_dir,
            web_dist: Mutex::new(None),
            shell_token: uuid::Uuid::new_v4().simple().to_string(),
            boot_id: uuid::Uuid::new_v4().simple().to_string()[..16].to_string(),
            exe_at: std::env::current_exe()
                .ok()
                .and_then(|p| fs::metadata(p).ok())
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64),
            update_lock: tokio::sync::Mutex::new(()),
            device_id,
            identity,
            admin,
            platform,
            scheduler,
            sessions: SessionManager::new(),
            devices,
            shell_approvals: Arc::new(ApprovalQueue::new(8, Duration::from_secs(300))),
            manage_approvals: Arc::new(ApprovalQueue::new(8, Duration::from_secs(300))),
            opened_folders: OpenedFolders::new(),
            tunnel: Mutex::new(None),
            relay: Mutex::new(None),
            runtime: RwLock::new(RuntimeState {
                config,
                feed_seq: 0,
                feed: VecDeque::with_capacity(600),
                running_ui: HashMap::new(),
                queued_ui: HashMap::new(),
                jobs_history: VecDeque::with_capacity(20),
                today_date,
                today_done: 0,
                today_failed: 0,
                machine: MachineHistory {
                    t: 0,
                    cpu: Vec::new(),
                    mem: Vec::new(),
                    gpu: None,
                    cpu_name: initial_sample.cpu_name,
                    cores: initial_sample.cores,
                    mem_total: initial_sample.mem_total,
                    gpu_name: initial_sample.gpu_name,
                },
                shelf: Vec::new(),
                worker_error: None,
                quitting: false,
                update: UpdateRuntimeState {
                    state: if recovery_required { "recovery_required" } else { "idle" }.into(),
                    at: None,
                    message: if recovery_required {
                        if rollback_version.is_some() {
                            "上次更新或回滚未完成，请先回滚恢复旧版本".into()
                        } else {
                            "上次更新或回滚未完成，且回滚备份不可用，请先修复安装".into()
                        }
                    } else {
                        String::new()
                    },
                    available: None,
                    rollback_version,
                    pending_version: None,
                    progress: None,
                },
                clip_last: None,
                clip_going: None,
                clip_outbox: None,
                clip_have: None,
                clip_sending: false,
                clip_seq: 0,
                telemetry_started: false,
                tray_again: false,
                desktop_updated: false,
            }),
            sse_tx,
            self_ref: OnceLock::new(),
            sse_pending: AtomicBool::new(false),
            keep_awake_on: AtomicBool::new(false),
            last_busy_ms: AtomicI64::new(now_ms()),
            asking: Mutex::new(None),
            told_ids: Mutex::new(HashSet::new()),
        });
        let _ = app.self_ref.set(Arc::downgrade(&app));
        app.restock_shelf();
        app.sync_keep_awake();
        app
    }

    pub fn set_web_dist(&self, path: PathBuf) {
        *self.web_dist.lock().unwrap() = Some(path);
    }

    pub fn set_worker_error(&self, err: Option<String>) {
        self.runtime.write().unwrap().worker_error = err;
        self.broadcast_state();
    }

    pub fn elevate_enabled(&self) -> bool {
        cfg!(windows) && !self.no_elevate_path.exists()
    }

    pub fn set_elevate(&self, on: bool) -> CoreResult<()> {
        if on {
            if let Err(err) = fs::remove_file(&self.no_elevate_path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    return Err(err.into());
                }
            }
        } else {
            let _ = fs::create_dir_all(&self.data_dir);
            fs::write(&self.no_elevate_path, b"0")?;
        }
        self.broadcast_state();
        Ok(())
    }

    pub fn sync_keep_awake(&self) {
        let now = now_ms();
        if self.is_busy_now() {
            self.last_busy_ms.store(now, Ordering::Relaxed);
        }
        let (paused, quitting, rest, has_running) = {
            let rt = self.runtime.read().unwrap();
            (
                rt.config.paused,
                rt.quitting,
                rt.config.rest,
                !rt.running_ui.is_empty(),
            )
        };
        let resting = rest
            && !self.is_busy_now()
            && now.saturating_sub(self.last_busy_ms.load(Ordering::Relaxed)) >= REST_QUIET_MS;
        let want = cfg!(windows) && !quitting && (!paused || has_running) && !resting;
        let was = self.keep_awake_on.swap(want, Ordering::Relaxed);
        if want != was {
            self.platform.set_keep_awake(want);
            let msg = if want {
                "接收任务期间本机不会自动睡眠，屏幕仍照常关闭"
            } else if resting {
                "已有半小时没有任务，本机恢复系统的自动睡眠"
            } else {
                "本机可以照常自动睡眠"
            };
            self.note("daumhost", msg);
        }
    }

    pub fn start_background_loops(self: &Arc<Self>) {
        // 1. Sleep-wake detector (5s tick; >30s jump triggers tunnel reconnect)
        let wake_app = self.clone();
        tokio::spawn(async move {
            let mut tick = now_ms();
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            loop {
                interval.tick().await;
                let now = now_ms();
                if now.saturating_sub(tick) > 30_000 {
                    wake_app.last_busy_ms.store(now, Ordering::Relaxed);
                    let (paused, quitting) = {
                        let rt = wake_app.runtime.read().unwrap();
                        (rt.config.paused, rt.quitting)
                    };
                    if !paused && !quitting {
                        wake_app.note("tunnel", "本机已从睡眠中唤醒，重新连接");
                        if let Some(ref sup) = *wake_app.tunnel.lock().unwrap() {
                            sup.reconnect();
                        }
                    }
                }
                tick = now;
            }
        });

        // 2. Keep-awake / REST_QUIET periodic monitor (30s tick)
        let awake_app = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                awake_app.sync_keep_awake();
            }
        });

        // 3. Auto-update scheduler (60s initial + 30 min interval)
        let upd_app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let mut interval = tokio::time::interval(Duration::from_secs(30 * 60));
            loop {
                interval.tick().await;
                let (auto_on, quitting) = {
                    let rt = upd_app.runtime.read().unwrap();
                    (rt.config.auto_update && rt.update.pending_version.is_none()
                        && rt.update.state != "recovery_required", rt.quitting)
                };
                if quitting {
                    break;
                }
                if !auto_on || upd_app.is_busy_now() {
                    continue;
                }
                if let Ok(Some(_cand)) = upd_app.check_for_updates().await {
                    if !upd_app.is_busy_now() {
                        let _ = upd_app.apply_pending_update(true).await;
                    }
                }
            }
        });
    }

    fn refresh_tray_asking(&self) {
        let heads: Vec<(String, String)> = [
            self.manage_approvals.head().map(|p| {
                let what = match p.action.as_str() {
                    "browse" => match p.path.as_deref() {
                        Some(path) if !path.is_empty() => format!("查看文件夹 {path}"),
                        _ => "查看本机的磁盘列表".to_string(),
                    },
                    "add" => format!("添加工作区 {}", p.name.unwrap_or_default()),
                    "set" => format!("修改工作区 {}", p.name.unwrap_or_default()),
                    "remove" => format!("移除工作区 {}", p.name.unwrap_or_default()),
                    other => format!("{other} {}", p.name.unwrap_or_default()),
                };
                (p.id, what)
            }),
            self.shell_approvals
                .head()
                .map(|p| (p.id, format!("执行 Shell 命令：{}", p.command))),
        ]
        .into_iter()
        .flatten()
        .collect();

        if heads.is_empty() {
            self.told_ids.lock().unwrap().clear();
            return;
        }
        let mut told = self.told_ids.lock().unwrap();
        for (id, what) in heads {
            if told.insert(id.clone()) {
                let clipped = clip_chars(&what, 120);
                *self.asking.lock().unwrap() = Some(TrayTell {
                    key: format!("ask:{id}"),
                    at: now_ms(),
                    title: "有请求待审批".into(),
                    text: format!("服务器请求{clipped}。单击此处打开 daumhost 审批，请在 5 分钟内处理。"),
                });
                break;
            }
        }
    }

    pub fn tray_text(&self) -> String {
        let tunnel = self.tunnel_state();
        let relay = self.relay_status();
        let rt = self.runtime.read().unwrap();
        let has_ssh = !rt.config.ssh.target.trim().is_empty();
        let has_relay = rt.config.relay.enabled && !rt.config.relay.url.trim().is_empty();
        let relay_active = has_relay && (!has_ssh || (relay.state == "up" && tunnel.state != "up"));
        let mode = if !rt.running_ui.is_empty() {
            "busy"
        } else if rt.config.paused {
            "off"
        } else if relay_active {
            match relay.state.as_str() {
                "up" => "idle",
                "error" | "denied" => "retry",
                _ => "connecting",
            }
        } else if tunnel.state == "up" {
            "idle"
        } else {
            tunnel.state.as_str()
        };
        let waiting = if !rt.queued_ui.is_empty() {
            format!("，另有 {} 个任务排队", rt.queued_ui.len())
        } else {
            String::new()
        };
        let busy_tip = if rt.running_ui.len() == 1 {
            let one = rt.running_ui.values().next().unwrap();
            format!("执行中：{}{waiting}", one.what)
        } else {
            format!("正在执行 {} 个任务{waiting}", rt.running_ui.len())
        };
        let tip_body = match mode {
            "busy" => busy_tip,
            "idle" if relay_active => "空闲，已通过 Relay 中继连接".into(),
            "idle" => format!(
                "空闲，已连接服务器（端口 {}）",
                tunnel.port.unwrap_or(0)
            ),
            "connecting" => "正在连接服务器".into(),
            "retry" => "无法连接服务器，将自动重试".into(),
            "auth" => "无法登录服务器，请打开 daumhost 查看".into(),
            "off" => "已暂停接收任务".into(),
            "unset" => "尚未配置服务器，请在设置中填写".into(),
            other => other.into(),
        };
        let pause_label = if rt.config.paused {
            "恢复接收任务"
        } else {
            "暂停接收任务"
        };
        let ended = rt.jobs_history.front().map(|last| {
            let (title, text) = if last.ok {
                (
                    "任务已完成".to_string(),
                    format!("{}，耗时 {}，结果已返回服务器。", last.what, fmt_took_zh(last.ms)),
                )
            } else {
                (
                    "任务失败".to_string(),
                    format!("{}。详细输出见 daumhost 的「动态」页。", last.what),
                )
            };
            TrayTell {
                key: format!("{}@{}", last.id, last.started),
                at: last.started + last.ms as i64,
                title,
                text,
            }
        });
        let asking = self.asking.lock().unwrap().clone();
        let tell = match (asking, ended) {
            (Some(a), Some(e)) => if a.at > e.at { Some(a) } else { Some(e) },
            (Some(a), None) => Some(a),
            (None, Some(e)) => Some(e),
            (None, None) => None,
        };
        let sanitize = |s: &str| {
            s.split('\n')
                .map(|p| p.trim())
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        [
            mode.to_string(),
            format!("daumhost · {tip_body}"),
            pause_label.to_string(),
            tell.as_ref().map(|t| t.key.clone()).unwrap_or_default(),
            tell.as_ref().map(|t| t.title.clone()).unwrap_or_default(),
            tell.as_ref().map(|t| t.text.clone()).unwrap_or_default(),
            if rt.config.autostart { "1" } else { "0" }.into(),
            if rt.config.shortcut { "1" } else { "0" }.into(),
            if rt.tray_again { "1" } else { "0" }.into(),
            if rt.config.clipboard { "1" } else { "0" }.into(),
            if rt.config.rest { "1" } else { "0" }.into(),
            if rt.config.paused { "1" } else { "0" }.into(),
            if !rt.config.paused && (has_ssh || has_relay) { "1" } else { "0" }.into(),
        ]
        .iter()
        .map(|s| sanitize(s))
        .collect::<Vec<_>>()
        .join("\n")
    }

    pub fn start_tunnel(self: &Arc<Self>, worker_port: u16) {
        let (ssh, paused) = {
            let rt = self.runtime.read().unwrap();
            (rt.config.ssh.clone(), rt.config.paused)
        };
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let sup = SshTunnelSupervisor::spawn(worker_port, ssh, paused, ev_tx);
        *self.tunnel.lock().unwrap() = Some(sup);

        let app = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    TunnelEvent::StateChanged(_) => app.broadcast_state(),
                    TunnelEvent::Log { kind, text } => app.note(&kind, &text),
                    TunnelEvent::Up { .. } => {
                        app.broadcast_state();
                        app.flush_clip_outbox();
                    }
                }
            }
        });
    }


    pub fn start_relay(self: &Arc<Self>, worker_port: u16) {
        let (relay_cfg, paused) = {
            let rt = self.runtime.read().unwrap();
            (rt.config.relay.clone(), rt.config.paused)
        };
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let sup = RelaySupervisor::spawn(
            worker_port,
            self.device_id.0.clone(),
            hostname_fallback(),
            self.platform.platform_id().into(),
            self.identity.clone(),
            relay_cfg,
            paused,
            ev_tx,
        );
        *self.relay.lock().unwrap() = Some(sup);

        let app = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    RelayEvent::StateChanged(_) | RelayEvent::PeersUpdated(_) => app.broadcast_state(),
                    RelayEvent::Log { kind, text } => app.note(&kind, &text),
                }
            }
        });
    }

    pub fn relay_status(&self) -> TransportStatus {
        self.relay
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.status())
            .unwrap_or(TransportStatus {
                kind: "relay".into(),
                state: "off".into(),
                endpoint: None,
                message: None,
            })
    }

    pub fn relay_peers(&self) -> Vec<RelayPeer> {
        self.relay
            .lock()
            .unwrap()
            .as_ref()
            .map(|r| r.peers())
            .unwrap_or_default()
    }

    pub fn set_update_channel(&self, channel: daumhost_core::update::UpdateChannel) -> CoreResult<()> {
        let _operation = self.update_lock.try_lock()
            .map_err(|_| CoreError::InvalidInput("更新正在进行，请完成后再切换通道".into()))?;
        {
            let mut rt = self.runtime.write().unwrap();
            if rt.quitting {
                return Err(CoreError::InvalidInput("应用正在退出或重启".into()));
            }
            if rt.update.state == "recovery_required" {
                return Err(CoreError::InvalidInput("上次更新尚未完成恢复，请先回滚".into()));
            }
            if rt.update.pending_version.is_some() {
                return Err(CoreError::InvalidInput("已有变更等待重启生效，暂不能切换通道".into()));
            }
            let mut next = rt.config.clone();
            next.update_channel = channel;
            self.save_config_locked(&next)?;
            rt.config = next;
            rt.update.available = None;
            rt.update.state = "idle".into();
            rt.update.at = None;
            rt.update.message = if channel == daumhost_core::update::UpdateChannel::Stable {
                "已切换至稳定版通道，请检查更新"
            } else {
                "已切换至预览版通道，请检查更新"
            }.into();
        }
        self.note("update", &format!("更新通道：{}", channel.as_str()));
        Ok(())
    }

    pub async fn check_for_updates(&self) -> CoreResult<Option<UpdateCandidate>> {
        let _operation = self.update_lock.try_lock()
            .map_err(|_| CoreError::InvalidInput("已有更新操作正在进行".into()))?;
        let (channel, repo) = {
            let mut rt = self.runtime.write().unwrap();
            if rt.quitting {
                return Err(CoreError::InvalidInput("应用正在退出或重启".into()));
            }
            if rt.update.state == "recovery_required" {
                return Err(CoreError::InvalidInput("上次更新尚未完成恢复，请先回滚".into()));
            }
            if rt.update.pending_version.is_some() {
                return Err(CoreError::InvalidInput("已有变更等待重启生效".into()));
            }
            rt.update.state = "checking".into();
            // A candidate from a previous successful check must not survive a failed re-check.
            rt.update.available = None;
            rt.update.progress = None;
            rt.update.at = Some(now_ms());
            rt.update.message = "正在检查 GitHub Releases 更新...".into();
            (
                rt.config.update_channel,
                rt.config
                    .update_repo
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string()),
            )
        };
        self.broadcast_state();

        let api_base = std::env::var("DAUMHOST_UPDATE_API_BASE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GITHUB_API.to_string());
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let current_ver = env!("CARGO_PKG_VERSION");

        match check_github_releases(&client, &api_base, &repo, current_ver, channel).await {
            Ok(Some(cand)) => {
                let msg = format!(
                    "发现新版本 {}（{}）",
                    cand.version,
                    if cand.prerelease { "预览版" } else { "稳定版" }
                );
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = "available".into();
                    rt.update.at = Some(now_ms());
                    rt.update.message = msg.clone();
                    rt.update.available = Some(cand.clone());
                }
                self.note("update", &msg);
                Ok(Some(cand))
            }
            Ok(None) => {
                let msg = format!("当前通道未发现可安装的更新（运行版本 {current_ver}）");
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = "latest".into();
                    rt.update.at = Some(now_ms());
                    rt.update.message = msg.clone();
                    rt.update.available = None;
                }
                self.note("update", &msg);
                Ok(None)
            }
            Err(e) => {
                let msg = format!("检查更新失败：{e}");
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = "error".into();
                    rt.update.at = Some(now_ms());
                    rt.update.message = msg.clone();
                }
                self.note("update", &msg);
                Err(e)
            }
        }
    }

    pub async fn apply_pending_update(&self, automatic: bool) -> CoreResult<UpdateApplyOutcome> {
        let _operation = self.update_lock.try_lock()
            .map_err(|_| CoreError::InvalidInput("已有更新操作正在进行".into()))?;
        if self.is_busy_now() {
            return Err(CoreError::InvalidInput("当前有任务或待审批请求，暂不安装更新".into()));
        }
        let candidate = {
            let rt = self.runtime.read().unwrap();
            if rt.quitting {
                return Err(CoreError::InvalidInput("应用正在退出或重启".into()));
            }
            if rt.update.state == "recovery_required" {
                return Err(CoreError::InvalidInput("上次更新尚未完成恢复，请先回滚".into()));
            }
            if rt.update.pending_version.is_some() {
                return Err(CoreError::InvalidInput("已有变更等待重启生效".into()));
            }
            if automatic && !rt.config.auto_update {
                return Err(CoreError::InvalidInput("自动更新已关闭".into()));
            }
            rt.update.available.clone()
        }
        .ok_or_else(|| CoreError::InvalidInput("请先检查更新并确认有可用版本".into()))?;

        {
            let mut rt = self.runtime.write().unwrap();
            rt.update.state = "downloading".into();
            rt.update.progress = None;
            rt.update.at = Some(now_ms());
            rt.update.message = format!("正在下载并校验版本 {}...", candidate.version);
        }
        self.broadcast_state();

        let pubkey = std::env::var("DAUMHOST_UPDATE_PUBKEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| daumhost_core::update::default_release_public_key().to_string());
        let install_dir = std::env::var("DAUMHOST_UPDATE_INSTALL_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root_dir.clone());
        // Metadata checks are short, but downloading complete binaries needs a larger
        // total time budget. Still abort if the connection stops delivering data.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(15 * 60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let current_ver = env!("CARGO_PKG_VERSION");

        let desktop_exe = std::env::var("DAUMHOST_DESKTOP_EXE").ok()
            .map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).map(PathBuf::from);
        let outcome = apply_github_update(
            &client,
            &candidate,
            &install_dir,
            &self.data_dir,
            current_ver,
            &pubkey,
            desktop_exe.as_deref(),
            |progress| {
                use daumhost_core::update::UpdatePhase;
                let state = match progress.phase {
                    UpdatePhase::Manifest | UpdatePhase::Download => "downloading",
                    UpdatePhase::Apply | UpdatePhase::Verify | UpdatePhase::Rollback => "installing",
                };
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = state.into();
                    rt.update.progress = Some(progress);
                }
                self.broadcast_state();
            },
            |dir, manifest| {
                let target_platform = daumhost_core::update::current_target_platform();
                let selected = daumhost_core::update::select_manifest_files(manifest, &target_platform);
                for (rel, entry) in selected {
                    let p = dir.join(rel);
                    let meta = fs::metadata(&p).map_err(|_| {
                        CoreError::Internal(format!("installed file missing: {rel}"))
                    })?;
                    if meta.len() == 0 {
                        return Err(CoreError::Internal(format!("installed file empty: {rel}")));
                    }
                    // If the updated file is a native daumhostd binary, verify `--version` executes cleanly
                    let is_daemon_bin = rel == "daumhostd" || rel == "daumhostd.exe";
                    if entry.executable && is_daemon_bin {
                        let header = fs::read(&p).ok().map(|b| b.into_iter().take(4).collect::<Vec<u8>>());
                        let is_native = match header.as_deref() {
                            Some([0x7f, b'E', b'L', b'F']) => cfg!(unix),
                            Some([b'M', b'Z', ..]) => cfg!(windows),
                            _ => false,
                        };
                        if is_native {
                            let out = std::process::Command::new(&p)
                                .arg("--version")
                                .output()
                                .map_err(|e| {
                                    CoreError::Internal(format!("failed executing updated {rel}: {e}"))
                                })?;
                            if !out.status.success() {
                                return Err(CoreError::Internal(format!(
                                    "updated {rel} --version exited with {:?}",
                                    out.status.code()
                                )));
                            }
                        }
                    }
                }
                if std::env::var("DAUMHOST_SIMULATE_UPDATE_FAIL").ok().as_deref() == Some("1") {
                    return Err(CoreError::Internal("simulated post-install verification failure".into()));
                }
                Ok(())
            },
        )
        .await;

        match outcome {
            Ok(mut res) => {
                let desktop_rel = if cfg!(windows) { "daumhost-desktop.exe" } else { "daumhost-desktop" };
                // A successful core transaction guarantees that the real desktop was replaced too.
                let desktop_updated = !res.rolled_back && desktop_exe.is_some()
                    && res.files_updated.iter().any(|f| f == desktop_rel);
                let rb = has_rollback_backup(&self.data_dir);
                let message = if res.rolled_back {
                    res.message.clone()
                } else {
                    format!("已写入版本 {}，重启后生效", res.version)
                };
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = if res.rolled_back { "rolled_back" } else { "installed" }.into();
                    rt.update.at = Some(now_ms());
                    rt.update.message = message.clone();
                    rt.update.progress = None;
                    rt.update.rollback_version = rb;
                    rt.update.available = None;
                    rt.update.pending_version = (!res.rolled_back).then(|| res.version.clone());
                    rt.tray_again = !res.rolled_back;
                    rt.desktop_updated = desktop_updated;
                }
                self.note("update", &message);
                res.message = message;
                Ok(res)
            }
            Err(e) => {
                let msg = format!("更新失败：{e}");
                self.record_update_error(&msg, matches!(&e, CoreError::RecoveryRequired(_)));
                Err(e)
            }
        }
    }

    fn record_update_error(&self, message: &str, force_recovery: bool) {
        {
            let mut rt = self.runtime.write().unwrap();
            let recovery = force_recovery || rt.update.state == "recovery_required"
                || has_recovery_required(&self.data_dir);
            rt.update.state = if recovery { "recovery_required" } else { "error" }.into();
            rt.update.at = Some(now_ms());
            rt.update.message = message.into();
            rt.update.rollback_version = has_rollback_backup(&self.data_dir);
            if recovery {
                rt.update.available = None;
                rt.update.pending_version = None;
                rt.desktop_updated = false;
                rt.tray_again = false;
            }
        }
        self.note("update", message);
    }

    // Serialize the update restart with install/rollback and make quitting visible before
    // releasing the update lock. A mixed installation cannot be restarted as a success.
    pub fn begin_update_restart(&self) -> CoreResult<bool> {
        let _operation = self.update_lock.try_lock()
            .map_err(|_| CoreError::InvalidInput("已有更新操作正在进行".into()))?;
        if self.is_busy_now() {
            return Err(CoreError::InvalidInput("仍有任务或待审批请求，暂不能重启".into()));
        }
        let mut rt = self.runtime.write().unwrap();
        if rt.update.state == "recovery_required" || has_recovery_required(&self.data_dir) {
            return Err(CoreError::InvalidInput("上次更新尚未完成恢复，请先回滚，不能重启到混合版本".into()));
        }
        if rt.quitting {
            return Err(CoreError::InvalidInput("应用正在退出或重启".into()));
        }
        rt.quitting = true;
        Ok(rt.desktop_updated)
    }

    pub fn rollback_update(&self) -> CoreResult<String> {
        let _operation = self.update_lock.try_lock()
            .map_err(|_| CoreError::InvalidInput("已有更新操作正在进行".into()))?;
        if self.is_busy_now() {
            return Err(CoreError::InvalidInput("仍有任务或待审批请求，暂不能回滚".into()));
        }
        if self.runtime.read().unwrap().quitting {
            return Err(CoreError::InvalidInput("应用正在退出或重启".into()));
        }
        if has_rollback_backup(&self.data_dir).is_none() {
            return Err(CoreError::NotFound("没有未使用的回滚备份".into()));
        }
        let install_dir = std::env::var("DAUMHOST_UPDATE_INSTALL_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root_dir.clone());
        let desktop_exe = std::env::var("DAUMHOST_DESKTOP_EXE").ok()
            .map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).map(PathBuf::from);
        // Do not even save configuration until the receipt belongs to this installation.
        validate_rollback_target(&install_dir, &self.data_dir, desktop_exe.as_deref())?;

        // Keep an explicitly rolled-back release from being immediately reinstalled by the scheduler.
        {
            let mut rt = self.runtime.write().unwrap();
            let mut config = rt.config.clone();
            config.auto_update = false;
            self.save_config_locked(&config)?;
            rt.config = config;
        }
        self.broadcast_state();

        let mut desktop_restored = false;
        let result = rollback_last_update(&install_dir, &self.data_dir, desktop_exe.as_deref(), |receipt| {
            // The core preflight has already checked both identities before restoring any files.
            if let Some(original_alias) = receipt.desktop_alias_path.as_deref() {
                restore_desktop_alias(Path::new(&receipt.backup_dir), original_alias)?;
                desktop_restored = true;
            } else if let Some(exe) = desktop_exe.as_deref() {
                let desktop_rel = if cfg!(windows) { "daumhost-desktop.exe" } else { "daumhost-desktop" };
                let desktop_install = install_dir.join(desktop_rel);
                let same = same_path(exe, &desktop_install)
                    || fs::canonicalize(exe).ok().zip(fs::canonicalize(&desktop_install).ok())
                        .is_some_and(|(a, b)| same_path(&a, &b));
                // No external desktop backup was recorded, so never guess an alias destination.
                desktop_restored = same && receipt.files.iter().any(|rel| rel == desktop_rel);
            }
            Ok(())
        });
        let from_ver = match result {
            Ok(version) => version,
            Err(e) => {
                self.record_update_error(&format!("回滚未完成：{e}"), matches!(&e, CoreError::RecoveryRequired(_)));
                return Err(e);
            }
        };
        let restart_needed = from_ver != env!("CARGO_PKG_VERSION") || desktop_restored;
        let msg = if restart_needed {
            format!("已恢复版本 {from_ver} 的文件，请重启以切换运行版本。已暂停自动更新。")
        } else {
            format!("已回滚，正在运行版本 {from_ver}。已暂停自动更新。")
        };
        {
            let mut rt = self.runtime.write().unwrap();
            rt.update.state = "rolled_back".into();
            rt.update.at = Some(now_ms());
            rt.update.message = msg.clone();
            rt.update.available = None;
            rt.update.rollback_version = None;
            rt.update.pending_version = restart_needed.then(|| from_ver.clone());
            rt.desktop_updated = desktop_restored || rt.desktop_updated;
            rt.tray_again = true;
        }
        self.note("update", &msg);
        Ok(from_ver)
    }

    pub fn start_telemetry_loop(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            loop {
                interval.tick().await;
                let sample: TelemetrySnapshot = app.platform.sample_telemetry();
                {
                    let mut rt = app.runtime.write().unwrap();
                    // First GetSystemTimes / /proc/stat call establishes the baseline delta.
                    if !rt.telemetry_started {
                        rt.telemetry_started = true;
                        if let Some(name) = sample.gpu_name {
                            rt.machine.gpu_name = Some(name);
                        }
                        continue;
                    }
                    rt.machine.t = now_ms();
                    rt.machine.cpu.push(sample.cpu_pct);
                    if rt.machine.cpu.len() > 60 {
                        rt.machine.cpu.remove(0);
                    }
                    rt.machine.mem.push(sample.mem_pct);
                    if rt.machine.mem.len() > 60 {
                        rt.machine.mem.remove(0);
                    }
                    if let Some(g) = sample.gpu_pct {
                        let list = rt.machine.gpu.get_or_insert_with(Vec::new);
                        list.push(g);
                        if list.len() > 60 {
                            list.remove(0);
                        }
                    }
                    if let Some(name) = sample.gpu_name {
                        rt.machine.gpu_name = Some(name);
                    }
                }
                app.broadcast_state();
            }
        });
    }

    pub fn note(&self, kind: &str, text: &str) {
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            let _ = writeln!(f, "{}  {}", Local::now().to_rfc3339(), text);
        }
        self.say(kind, text, None);
    }

    pub fn say(&self, kind: &str, text: &str, job: Option<u64>) {
        let line = {
            let mut rt = self.runtime.write().unwrap();
            rt.feed_seq += 1;
            let item = FeedLine {
                n: rt.feed_seq,
                t: now_ms(),
                kind: kind.to_string(),
                text: text.to_string(),
                job,
            };
            rt.feed.push_back(item.clone());
            while rt.feed.len() > 600 {
                rt.feed.pop_front();
            }
            item
        };
        if let Ok(lines_json) = serde_json::to_string(&vec![line]) {
            let _ = self.sse_tx.send(format!("event: lines\ndata: {lines_json}\n\n"));
        }
        self.broadcast_state();
    }

    pub fn broadcast_state(&self) {
        let Some(app) = self.self_ref.get().and_then(Weak::upgrade) else {
            return;
        };
        if self.sse_pending.swap(true, Ordering::AcqRel) {
            return;
        }
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            app.sse_pending.store(false, Ordering::Release);
            if let Ok(json) = serde_json::to_string(&app.ui_state_json()) {
                let _ = app.sse_tx.send(format!("data: {json}\n\n"));
            }
        });
    }

    pub fn tunnel_state(&self) -> TunnelState {
        self.tunnel
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.current_state())
            .unwrap_or_default()
    }

    pub fn is_busy_now(&self) -> bool {
        self.scheduler.is_busy()
            || self.shell_approvals.head().is_some()
            || self.manage_approvals.head().is_some()
    }

    pub fn restock_shelf(&self) {
        let mut groups = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.keep_dir) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort_by(|a, b| {
                let an = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
                natural_cmp(bn, an)
            });
            for d in dirs {
                let name = d
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let meta: serde_json::Value = fs::read_to_string(d.join("job.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or(serde_json::Value::Null);
                let mut files = Vec::new();
                collect_shelf_files(&self.keep_dir, &d, &d, &mut files);
                if files.is_empty() {
                    continue;
                }
                let dir_mtime = fs::metadata(&d)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|dur| dur.as_millis() as i64)
                    .unwrap_or_else(now_ms);
                let at = meta.get("at").and_then(|v| v.as_i64()).unwrap_or(dir_mtime);
                let ms = meta.get("ms").and_then(|v| v.as_u64());
                let what = meta
                    .get("preset")
                    .and_then(|p| p.as_str())
                    .map(|p| {
                        let ws = meta.get("workspace").and_then(|w| w.as_str()).unwrap_or("");
                        let args_str = meta
                            .get("args")
                            .and_then(|a| a.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                            .unwrap_or_default();
                        if args_str.is_empty() {
                            format!("{ws}/{p}")
                        } else {
                            format!("{ws}/{p} {args_str}")
                        }
                    })
                    .unwrap_or_else(|| name.clone());
                groups.push(ShelfGroup {
                    name,
                    at,
                    ms,
                    what,
                    files,
                });
            }
        }
        self.runtime.write().unwrap().shelf = groups;
    }

    pub fn ui_state_json(&self) -> serde_json::Value {
        let rt = self.runtime.read().unwrap();
        let resolved = resolve_workspaces(&rt.config.workspaces);
        let platform_id = self.platform.platform_id();
        let mut missing = Vec::new();
        if rt.config.ssh.target.is_empty() && !rt.config.relay.enabled {
            missing.push("服务器的 SSH 地址".to_string());
        }
        for w in &resolved {
            for k in missing_env(w, platform_id) {
                let label = w
                    .spec
                    .env
                    .iter()
                    .find(|e| e.key == k)
                    .and_then(|e| e.label.clone())
                    .unwrap_or_else(|| k.clone());
                missing.push(format!("工作区 {} 的「{}」", w.name, label));
            }
        }
        let workspaces_view: Vec<serde_json::Value> = resolved
            .iter()
            .map(|w| {
                serde_json::json!({
                    "name": w.name,
                    "error": w.spec.error,
                    "fields": w.spec.env,
                    "presets": w.spec.presets.iter().map(|(n, p)| serde_json::json!({
                        "name": n,
                        "description": p.description.clone().unwrap_or_default()
                    })).collect::<Vec<_>>(),
                    "missing": missing_env(w, platform_id),
                })
            })
            .collect();

        let today_str = Local::now().format("%Y-%m-%d").to_string();
        let (done, failed) = if rt.today_date == today_str {
            (rt.today_done, rt.today_failed)
        } else {
            (0, 0)
        };
        let page_mtime = self
            .web_dist
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|d| fs::metadata(d.join("index.html")).ok())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        let waiting = if rt.clip_outbox.is_some() && self.tunnel_state().state != "up" {
            rt.clip_outbox
                .as_ref()
                .map(|item| serde_json::json!({ "type": item.kind, "size": item.data.len() }))
        } else {
            None
        };

        serde_json::json!({
            "tunnel": self.tunnel_state(),
            "running": rt.running_ui.values().cloned().collect::<Vec<_>>(),
            "queued": rt.queued_ui.values().cloned().collect::<Vec<_>>(),
            "parallel": rt.config.normalized_parallel(),
            "manage": {
                "mode": rt.config.manage.as_str(),
                "pending": self.manage_approvals.head(),
                "behind": self.manage_approvals.behind(),
            },
            "jobs": rt.jobs_history,
            "today": { "day": today_str, "done": done, "failed": failed },
            "workerError": rt.worker_error,
            "config": rt.config,
            "workspaces": workspaces_view,
            "shell": {
                "mode": shell_mode(&rt.config.shell, self.admin),
                "admin": self.admin,
                "workspaces": resolved.iter().map(|w| w.name.clone()).collect::<Vec<_>>(),
                "pending": self.shell_approvals.head(),
                "behind": self.shell_approvals.behind(),
                "rules": rt.config.shell.rules,
            },
            "elevate": { "on": self.elevate_enabled(), "admin": self.admin },
            "missing": missing,
            "autostart": rt.config.autostart,
            "shortcut": rt.config.shortcut,
            "canShortcut": cfg!(windows),
            "platform": platform_id,
            "deviceId": self.device_id.0,
            "devicePubKey": self.identity.pubkey_hex,
            "deviceFingerprint": self.identity.fingerprint,
            "relay": {
                "status": self.relay_status(),
                "peers": self.relay_peers(),
            },
            "devices": self.devices.list(),
            "sessions": self.sessions.active(),
            "machine": rt.machine,
            "shelf": rt.shelf,
            "update": rt.update,
            "updateChannel": rt.config.update_channel.as_str(),
            "version": { "name": env!("CARGO_PKG_VERSION"), "kind": "rust-daemon", "at": self.exe_at },
            "desktopVersion": std::env::var("DAUMHOST_DESKTOP_VERSION").ok().filter(|v| !v.is_empty()),
            "autoUpdate": rt.config.auto_update,
            "clipboard": {
                "on": rt.config.clipboard,
                "last": rt.clip_last,
                "going": rt.clip_going,
                "waiting": waiting,
            },
            "theme": rt.config.theme,
            "paths": { "log": self.log_path.to_string_lossy() },
            "page": page_mtime,
            "boot": self.boot_id,
        })
    }

    pub fn save_config_locked(&self, cfg: &AppConfig) -> CoreResult<()> {
        cfg.save(&self.config_path)
    }

    pub fn validate_and_apply_workspaces(
        &self,
        entries: Vec<WorkspaceEntry>,
    ) -> CoreResult<Vec<WorkspaceEntry>> {
        if entries.len() > 32 {
            return Err(CoreError::InvalidInput("工作区配置的格式无效".into()));
        }
        let mut out = Vec::new();
        for w in entries {
            let name = w.name.trim().to_string();
            let path = w.path.trim().to_string();
            if !name.is_empty() && !is_valid_name(&name) {
                return Err(CoreError::InvalidInput(format!(
                    "工作区名称只能包含字母、数字和「.」「_」「-」：{name}"
                )));
            }
            if path.is_empty() {
                return Err(CoreError::InvalidInput("每个工作区都必须填写路径".into()));
            }
            let mut env = BTreeMap::new();
            for (k, v) in w.env {
                if !is_valid_env_key(&k) {
                    return Err(CoreError::InvalidInput(format!("无效的环境变量名：{k}")));
                }
                if !v.trim().is_empty() {
                    env.insert(k, v.trim().to_string());
                }
            }
            out.push(WorkspaceEntry { name, path, env });
        }
        let resolved = resolve_workspaces(&out);
        let mut seen = std::collections::HashSet::new();
        for w in &resolved {
            if !seen.insert(w.name.clone()) {
                return Err(CoreError::InvalidInput(format!(
                    "工作区名称重复：{}。请为其中一个指定其他名称",
                    w.name
                )));
            }
        }
        Ok(out)
    }

    pub fn sync_tunnel_from_config(&self) {
        let (ssh, relay, paused) = {
            let rt = self.runtime.read().unwrap();
            (rt.config.ssh.clone(), rt.config.relay.clone(), rt.config.paused)
        };
        if let Some(ref sup) = *self.tunnel.lock().unwrap() {
            sup.update(ssh, paused);
        }
        if let Some(ref rsup) = *self.relay.lock().unwrap() {
            rsup.reconfigure(relay, paused);
        }
    }
}

#[async_trait]
impl ControlService for DaemonApp {
    async fn hello(&self, _session: &SessionInfo) -> HelloResponse {
        let (limit, running, queued, accepting) = self.scheduler.snapshot();
        let rt = self.runtime.read().unwrap();
        let resolved = resolve_workspaces(&rt.config.workspaces);
        let platform_id = self.platform.platform_id();
        HelloResponse {
            service: "daumhost".into(),
            protocol: PROTOCOL_VERSION,
            features: FEATURES.iter().map(|s| s.to_string()).collect(),
            platform: platform_id.into(),
            device_id: Some(self.device_id.0.clone()),
            accepting: accepting && !rt.config.paused && !rt.quitting,
            limit,
            running,
            queued,
            shell: shell_mode(&rt.config.shell, self.admin).into(),
            manage: rt.config.manage.as_str().into(),
            clipboard: rt.config.clipboard,
            workspaces: offer_workspaces(&resolved, platform_id),
        }
    }

    async fn run_job(
        &self,
        _session: &SessionInfo,
        req: JobRequest,
        events: mpsc::UnboundedSender<StreamEvent<JobReply>>,
        cancel: watch::Receiver<bool>,
    ) -> CoreResult<JobReply> {
        let id = self.scheduler.next_job_id();
        let t0 = now_ms();
        let job_dir = self.jobs_dir.join(id.to_string());
        let job_dir_str = job_dir.to_string_lossy().to_string();

        match req {
            JobRequest::Shell {
                command,
                workspace,
                cwd,
                timeout,
            } => {
                let (enabled, yolo, rules, resolved) = {
                    let rt = self.runtime.read().unwrap();
                    let yolo_active = self.admin && rt.config.shell.enabled && rt.config.shell.yolo;
                    (
                        rt.config.shell.enabled,
                        yolo_active,
                        rt.config.shell.rules.clone(),
                        resolve_workspaces(&rt.config.workspaces),
                    )
                };
                if !enabled {
                    return Err(CoreError::Denied(
                        "Shell is disabled; enable it in the local daumhost settings".into(),
                    ));
                }
                let chosen_ws = match workspace.as_deref() {
                    Some(name) => Some(
                        resolved
                            .iter()
                            .find(|w| w.name == name)
                            .cloned()
                            .ok_or_else(|| {
                                CoreError::NotFound(format!("no workspace \"{name}\" on this machine"))
                            })?,
                    ),
                    None => resolved.first().cloned(),
                };
                let ws_root_path: Option<PathBuf> = match &chosen_ws {
                    Some(w) => Some(PathBuf::from(&w.path)),
                    None if yolo => std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .map(PathBuf::from),
                    None => None,
                };
                let mut validated = validate_shell_request(
                    &command,
                    cwd.as_deref(),
                    timeout,
                    ws_root_path.as_deref(),
                    yolo,
                )?;
                validated.workspace = chosen_ws.as_ref().map(|w| w.name.clone());

                let mut approval = if yolo {
                    Some("yolo")
                } else if rules
                    .iter()
                    .any(|r| matches_shell_rule(r, &validated.command, &validated.cwd))
                {
                    Some("allowlist")
                } else {
                    None
                };

                if approval.is_none() {
                    let _ = events.send(StreamEvent::Pending);
                    let pending_item = new_shell_pending(&validated);
                    let pid = pending_item.id.clone();
                    self.note("shell", &format!("Shell 请求等待审批：{}", validated.command));
                    self.refresh_tray_asking();
                    self.broadcast_state();
                    let decision = self
                        .shell_approvals
                        .ask(pid, pending_item, cancel.clone())
                        .await;
                    self.refresh_tray_asking();
                    self.broadcast_state();
                    let decision = match decision {
                        Ok(d) => d,
                        Err(e) => {
                            let ms = (now_ms() - t0).max(0) as u64;
                            let what = format!("Shell：{}", validated.command);
                            self.record_job_finished(id, &what, t0, ms, false, vec![], vec![], &e.to_string());
                            return Err(e);
                        }
                    };
                    match decision.as_deref() {
                        Some("once") | Some("remember") => {
                            // Re-check policy and re-canonicalize cwd after manual approval
                            let (enabled_now, yolo_now, resolved_now) = {
                                let rt = self.runtime.read().unwrap();
                                (
                                    rt.config.shell.enabled,
                                    self.admin && rt.config.shell.enabled && rt.config.shell.yolo,
                                    resolve_workspaces(&rt.config.workspaces),
                                )
                            };
                            if !enabled_now {
                                let msg = "Shell was disabled while awaiting approval";
                                let ms = (now_ms() - t0).max(0) as u64;
                                self.record_job_finished(id, &format!("Shell：{}", validated.command), t0, ms, false, vec![], vec![], msg);
                                return Err(CoreError::Denied(msg.into()));
                            }
                            let ws_now = chosen_ws
                                .as_ref()
                                .and_then(|c| resolved_now.iter().find(|w| w.name == c.name));
                            let root_now = ws_now.map(|w| PathBuf::from(&w.path));
                            let rechecked = validate_shell_request(
                                &command,
                                cwd.as_deref(),
                                timeout,
                                root_now.as_deref(),
                                yolo_now,
                            )?;
                            if !yolo_now && !same_path(&strip_verbatim_prefix(&rechecked.cwd), &strip_verbatim_prefix(&validated.cwd)) {
                                let msg = "Shell working directory changed while awaiting approval";
                                let ms = (now_ms() - t0).max(0) as u64;
                                self.record_job_finished(id, &format!("Shell：{}", validated.command), t0, ms, false, vec![], vec![], msg);
                                return Err(CoreError::Denied(msg.into()));
                            }
                            validated.cwd = rechecked.cwd;
                            approval = Some("manual");
                        }
                        _ => {
                            let msg = "Shell approval denied, expired or cancelled";
                            let ms = (now_ms() - t0).max(0) as u64;
                            self.record_job_finished(id, &format!("Shell：{}", validated.command), t0, ms, false, vec![], vec![], msg);
                            return Err(CoreError::Denied(msg.into()));
                        }
                    }
                }

                let what = format!("Shell：{}", validated.command);
                let (ahead_tx, mut ahead_rx) = mpsc::unbounded_channel();
                let ev_clone = events.clone();
                tokio::spawn(async move {
                    while let Some(ahead) = ahead_rx.recv().await {
                        let _ = ev_clone.send(StreamEvent::Queued { ahead });
                    }
                });

                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.queued_ui.insert(
                        id,
                        QueuedJobView {
                            id,
                            kind: "shell".into(),
                            what: what.clone(),
                            at: now_ms(),
                        },
                    );
                }
                self.sync_keep_awake();
                self.broadcast_state();

                let summary = RunningJobSummary {
                    id,
                    kind: "shell".into(),
                    workspace: validated.workspace.clone(),
                    preset: None,
                    args: None,
                    command: Some(validated.command.clone()),
                };
                let _permit = self
                    .scheduler
                    .acquire(id, None, 1, summary, ahead_tx, cancel.clone())
                    .await
                    .inspect_err(|e| {
                        self.runtime.write().unwrap().queued_ui.remove(&id);
                        let ms = (now_ms() - t0).max(0) as u64;
                        self.record_job_finished(id, &what, t0, ms, false, vec![], vec![], &e.to_string());
                        self.broadcast_state();
                    })?;

                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.queued_ui.remove(&id);
                    rt.running_ui.insert(
                        id,
                        ActiveJobView {
                            id,
                            kind: "shell".into(),
                            what: what.clone(),
                            started: now_ms(),
                            n: 0,
                            total: None,
                        },
                    );
                }
                self.sync_keep_awake();
                let _ = events.send(StreamEvent::Started);
                let approval_label = approval.unwrap_or("manual");
                self.note("shell", &format!("开始执行任务 #{id}：{what} ({approval_label})"));
                self.say(
                    "out",
                    &format!("> [{}] {} ({approval_label})", validated.cwd.display(), validated.command),
                    Some(id),
                );

                let env = chosen_ws.map(|w| w.env).unwrap_or_default();
                let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
                let log_drain = self.spawn_output_pump(id, out_rx);

                let res = self
                    .platform
                    .execute_shell(
                        &validated.command,
                        &validated.cwd,
                        &env,
                        validated.timeout,
                        cancel,
                        out_tx,
                    )
                    .await;
                let _ = log_drain.await;

                let ms = (now_ms() - t0).max(0) as u64;
                self.record_job_finished(id, &what, t0, ms, res.ok, vec![], vec![], &res.log);
                self.sync_keep_awake();
                Ok(JobReply {
                    ok: res.ok,
                    code: res.code,
                    log: res.log,
                    files: BTreeMap::new(),
                })
            }
            JobRequest::Preset {
                workspace,
                preset,
                args,
                files,
            } => {
                let platform_id = self.platform.platform_id();
                let prepare = || -> CoreResult<_> {
                    let rt = self.runtime.read().unwrap();
                    let resolved = resolve_workspaces(&rt.config.workspaces);
                    let w = resolved
                        .into_iter()
                        .find(|x| x.name == workspace)
                        .ok_or_else(|| {
                            CoreError::NotFound(format!("no workspace \"{workspace}\" on this machine"))
                        })?;
                    if let Some(ref err) = w.spec.error {
                        return Err(CoreError::InvalidInput(format!("workspace {}: {err}", w.name)));
                    }
                    let p = w.spec.presets.get(&preset).cloned().ok_or_else(|| {
                        CoreError::NotFound(format!("workspace {} has no preset \"{preset}\"", w.name))
                    })?;
                    let lack = missing_env(&w, platform_id);
                    if !lack.is_empty() {
                        return Err(CoreError::InvalidInput(format!(
                            "workspace {} is not set up here yet: {} (in the local daumhost settings)",
                            w.name,
                            lack.join(", ")
                        )));
                    }
                    let argv = command_of(&p, &args, &job_dir_str, &w.path)?;
                    for rel in files.keys() {
                        if !uploadable(&p, rel) {
                            return Err(CoreError::InvalidInput(format!(
                                "not taken by the preset: {rel}"
                            )));
                        }
                    }
                    let mut env = w.env.clone();
                    for (k, v) in &p.env {
                        env.insert(k.clone(), fill_vars(v, &job_dir_str, &w.path));
                    }
                    Ok((w, p, argv, env))
                };

                let (w_initial, _, _, _) = match prepare() {
                    Ok(v) => v,
                    Err(e) => {
                        let what = if args.is_empty() {
                            format!("{workspace}/{preset}")
                        } else {
                            format!("{workspace}/{preset} {}", args.join(" "))
                        };
                        let ms = (now_ms() - t0).max(0) as u64;
                        self.record_job_finished(id, &what, t0, ms, false, vec![], vec![], &e.to_string());
                        return Err(e);
                    }
                };
                let lane_room = w_initial.spec.parallel.unwrap_or(1);
                let what = if args.is_empty() {
                    format!("{workspace}/{preset}")
                } else {
                    format!("{workspace}/{preset} {}", args.join(" "))
                };

                let (ahead_tx, mut ahead_rx) = mpsc::unbounded_channel();
                let ev_clone = events.clone();
                tokio::spawn(async move {
                    while let Some(ahead) = ahead_rx.recv().await {
                        let _ = ev_clone.send(StreamEvent::Queued { ahead });
                    }
                });

                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.queued_ui.insert(
                        id,
                        QueuedJobView {
                            id,
                            kind: "preset".into(),
                            what: what.clone(),
                            at: now_ms(),
                        },
                    );
                }
                self.sync_keep_awake();
                self.broadcast_state();

                let summary = RunningJobSummary {
                    id,
                    kind: "preset".into(),
                    workspace: Some(workspace.clone()),
                    preset: Some(preset.clone()),
                    args: Some(args.clone()),
                    command: None,
                };
                let _permit = self
                    .scheduler
                    .acquire(id, Some(workspace.clone()), lane_room, summary, ahead_tx, cancel.clone())
                    .await
                    .inspect_err(|e| {
                        self.runtime.write().unwrap().queued_ui.remove(&id);
                        let ms = (now_ms() - t0).max(0) as u64;
                        self.record_job_finished(id, &what, t0, ms, false, vec![], vec![], &e.to_string());
                        self.broadcast_state();
                    })?;

                let (w, p, mut argv, env) = prepare()?;
                if argv.first().map(|s| s.as_str()) == Some("node") {
                    if let Some(bundled) = self.resolve_bundled_node() {
                        argv[0] = bundled;
                    }
                }
                let _ = fs::remove_dir_all(&job_dir);
                fs::create_dir_all(&job_dir)?;
                for (rel, b64) in &files {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .map_err(|e| CoreError::InvalidInput(format!("invalid base64 for {rel}: {e}")))?;
                    let target = job_dir.join(rel);
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(target, bytes)?;
                }

                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.queued_ui.remove(&id);
                    rt.running_ui.insert(
                        id,
                        ActiveJobView {
                            id,
                            kind: "preset".into(),
                            what: what.clone(),
                            started: now_ms(),
                            n: 0,
                            total: None,
                        },
                    );
                }
                self.sync_keep_awake();
                let _ = events.send(StreamEvent::Started);
                self.note("job", &format!("开始执行任务 #{id}：{what}"));
                self.say("out", &format!("> {}", argv.join(" ")), Some(id));

                let cwd = PathBuf::from(fill_vars(
                    p.cwd.as_deref().unwrap_or("{workspace}"),
                    &job_dir_str,
                    &w.path,
                ));
                let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
                let log_task = self.spawn_output_pump(id, out_rx);

                let res = self
                    .platform
                    .run_process(
                        &argv[0],
                        &argv[1..],
                        &cwd,
                        &env,
                        p.timeout.unwrap_or(0),
                        cancel,
                        out_tx,
                    )
                    .await;
                let _ = log_task.await;

                let mut made = BTreeMap::new();
                let mut log = res.log;
                let mut ok = res.ok;
                let mut code = res.code;
                if ok {
                    match collect_outputs_default(&p, &job_dir_str, &w.path) {
                        Ok(collected) => made = collected,
                        Err(e) => {
                            log.push_str(&format!("{e}\n"));
                            ok = false;
                            code = Some(1);
                        }
                    }
                }
                let _ = fs::remove_dir_all(&job_dir);

                let mut kept_paths = Vec::new();
                if ok && !made.is_empty() {
                    let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
                    let into = self.keep_dir.join(format!("{stamp}_{id}"));
                    for (name, data) in &made {
                        let dst = into.join(name);
                        if let Some(parent) = dst.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if fs::write(&dst, data).is_ok() {
                            kept_paths.push(dst.to_string_lossy().to_string());
                        }
                    }
                    let meta = serde_json::json!({
                        "at": t0,
                        "ms": (now_ms() - t0).max(0),
                        "workspace": workspace,
                        "preset": preset,
                        "args": args,
                    });
                    let _ = fs::write(into.join("job.json"), meta.to_string());
                    prune_keep_dir(&self.keep_dir, 30);
                    self.restock_shelf();
                }

                let ms = (now_ms() - t0).max(0) as u64;
                let file_names: Vec<String> = made.keys().cloned().collect();
                self.record_job_finished(id, &what, t0, ms, ok, file_names, kept_paths, &log);
                self.sync_keep_awake();

                let files_b64 = made
                    .into_iter()
                    .map(|(k, v)| (k, base64::engine::general_purpose::STANDARD.encode(v)))
                    .collect();

                Ok(JobReply {
                    ok,
                    code,
                    log,
                    files: files_b64,
                })
            }
        }
    }

    async fn change_workspace(
        &self,
        _session: &SessionInfo,
        req: WorkspaceChangeRequest,
        events: mpsc::UnboundedSender<StreamEvent<WorkspaceChangeReply>>,
        cancel: watch::Receiver<bool>,
    ) -> CoreResult<WorkspaceChangeReply> {
        let (mode, current_list, fallback_env) = {
            let rt = self.runtime.read().unwrap();
            (rt.config.manage, rt.config.workspaces.clone(), rt.config.env.clone())
        };
        if mode == ManageMode::Off {
            return Err(CoreError::Denied(
                "the owner does not let the server manage workspaces or look through folders: allow it in the local daumhost settings".into(),
            ));
        }
        let plan = plan_workspace_change(&current_list, &req, &fallback_env)?;
        if mode == ManageMode::Ask {
            let _ = events.send(StreamEvent::Pending);
            let item = new_manage_pending(
                req.action.clone(),
                Some(req.name.clone()),
                None,
                plan.lines.clone(),
                plan.presets.clone(),
            );
            let pid = item.id.clone();
            self.note("daumhost", &format!("服务器请求变更工作区 {}，等待本机审批", req.name));
            self.refresh_tray_asking();
            self.broadcast_state();
            let decision = self.manage_approvals.ask(pid, item, cancel).await?;
            self.refresh_tray_asking();
            self.broadcast_state();
            if decision.as_deref() != Some("allow") {
                return Err(CoreError::Denied(
                    "the owner denied or timed out the workspace change".into(),
                ));
            }
        }
        let mut rt = self.runtime.write().unwrap();
        if rt.config.manage == ManageMode::Off {
            return Err(CoreError::Denied("workspace management disabled".into()));
        }
        let now_plan = plan_workspace_change(&rt.config.workspaces, &req, &rt.config.env)?;
        if now_plan.lines != plan.lines {
            return Err(CoreError::InvalidInput(
                "the workspaces changed while the change awaited approval: send it again".into(),
            ));
        }
        if let Some(ref dir) = now_plan.create {
            fs::create_dir_all(dir)?;
        }
        rt.config.workspaces = now_plan.list;
        let _ = self.save_config_locked(&rt.config);
        let resolved = resolve_workspaces(&rt.config.workspaces);
        let platform_id = self.platform.platform_id();
        let ws_summary = resolved.into_iter().find(|w| w.name == req.name).map(|w| {
            WorkspaceChangeSummary {
                name: w.name.clone(),
                path: w.path.clone(),
                error: w.spec.error.clone(),
                missing: missing_env(&w, platform_id),
                presets: w.spec.presets.keys().cloned().collect(),
            }
        });
        drop(rt);
        self.broadcast_state();
        Ok(WorkspaceChangeReply {
            ok: true,
            action: Some(req.action),
            workspace: ws_summary,
            imported: now_plan.imported,
            created: now_plan.create,
            error: None,
        })
    }

    async fn browse_folder(
        &self,
        _session: &SessionInfo,
        req: BrowseRequest,
        events: mpsc::UnboundedSender<StreamEvent<BrowseReply>>,
        cancel: watch::Receiver<bool>,
    ) -> CoreResult<BrowseReply> {
        let (mode, resolved) = {
            let rt = self.runtime.read().unwrap();
            (rt.config.manage, resolve_workspaces(&rt.config.workspaces))
        };
        if mode == ManageMode::Off {
            return Err(CoreError::Denied(
                "the owner does not let the server manage workspaces or look through folders: allow it in the local daumhost settings".into(),
            ));
        }
        let target_path: Option<PathBuf> = match req.path.as_deref() {
            Some(p) if !p.is_empty() => {
                let fp = full_path(p)?;
                Some(fs::canonicalize(&fp).unwrap_or(fp))
            }
            _ => None,
        };
        let in_workspace = target_path.as_ref().map_or(false, |p| {
            resolved.iter().any(|w| {
                let wr = fs::canonicalize(&w.path).unwrap_or_else(|_| PathBuf::from(&w.path));
                within_path(p, &wr)
            })
        });
        let already_open = self.opened_folders.is_open(target_path.as_deref());

        if mode == ManageMode::Ask && !in_workspace && !already_open {
            let _ = events.send(StreamEvent::Pending);
            let item = new_manage_pending(
                "browse".into(),
                None,
                target_path.as_ref().map(|p| p.to_string_lossy().to_string()),
                vec![],
                vec![],
            );
            let pid = item.id.clone();
            self.note("daumhost", "服务器请求查看文件夹，等待本机审批");
            self.refresh_tray_asking();
            self.broadcast_state();
            let decision = self.manage_approvals.ask(pid, item, cancel).await?;
            self.refresh_tray_asking();
            self.broadcast_state();
            if decision.as_deref() != Some("allow") {
                return Err(CoreError::Denied("the owner denied folder browse".into()));
            }
            self.opened_folders.allow(target_path.clone());
        }
        list_folder(target_path.as_deref().and_then(|p| p.to_str()), 1000)
    }

    async fn set_clipboard(
        &self,
        _session: &SessionInfo,
        req: ClipSetRequest,
    ) -> CoreResult<ClipSetReply> {
        let clip_on = self.runtime.read().unwrap().config.clipboard;
        if !clip_on {
            return Err(CoreError::Denied(
                "the owner has not turned on 同步剪贴板 (clipboard sync) in the local daumhost settings".into(),
            ));
        }
        match req {
            ClipSetRequest::Text { text } => {
                if text.is_empty() || text.len() > MAX_CLIP_BYTES {
                    return Err(CoreError::InvalidInput("clipboard text empty or over 20 MB".into()));
                }
                let size = text.len();
                let res = self.platform.set_clipboard_text(&text).await;
                let mut rt = self.runtime.write().unwrap();
                match res {
                    Ok(()) => {
                        rt.clip_have = Some(clip_digest("text", text.as_bytes()));
                        rt.clip_last = Some(ClipLast {
                            way: "down".into(),
                            kind: "text".into(),
                            size,
                            at: now_ms(),
                            ok: true,
                            why: None,
                            again: None,
                        });
                        drop(rt);
                        self.note("daumhost", &format!("已收到服务器剪贴板文字（{}）", fmt_bytes_zh(size)));
                        Ok(ClipSetReply {
                            ok: true,
                            kind: Some("text".into()),
                            size: Some(size),
                            error: None,
                        })
                    }
                    Err(e) => {
                        rt.clip_last = Some(ClipLast {
                            way: "down".into(),
                            kind: "text".into(),
                            size,
                            at: now_ms(),
                            ok: false,
                            why: Some(e.to_string()),
                            again: None,
                        });
                        drop(rt);
                        self.broadcast_state();
                        Err(e)
                    }
                }
            }
            ClipSetRequest::Image { data } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| CoreError::InvalidInput(format!("invalid image base64: {e}")))?;
                if bytes.is_empty() || bytes.len() > MAX_CLIP_BYTES {
                    return Err(CoreError::InvalidInput("clipboard image empty or over 20 MB".into()));
                }
                let size = bytes.len();
                let res = self.platform.set_clipboard_image(&bytes).await;
                let mut rt = self.runtime.write().unwrap();
                match res {
                    Ok(()) => {
                        rt.clip_have = Some(clip_digest("image", &bytes));
                        rt.clip_last = Some(ClipLast {
                            way: "down".into(),
                            kind: "image".into(),
                            size,
                            at: now_ms(),
                            ok: true,
                            why: None,
                            again: None,
                        });
                        drop(rt);
                        self.note("daumhost", &format!("已收到服务器剪贴板图片（{}）", fmt_bytes_zh(size)));
                        Ok(ClipSetReply {
                            ok: true,
                            kind: Some("image".into()),
                            size: Some(size),
                            error: None,
                        })
                    }
                    Err(e) => {
                        rt.clip_last = Some(ClipLast {
                            way: "down".into(),
                            kind: "image".into(),
                            size,
                            at: now_ms(),
                            ok: false,
                            why: Some(e.to_string()),
                            again: None,
                        });
                        drop(rt);
                        self.broadcast_state();
                        Err(e)
                    }
                }
            }
        }
    }

    async fn power_action(
        &self,
        _session: &SessionInfo,
        req: PowerRequest,
    ) -> CoreResult<PowerReply> {
        match req.action.as_str() {
            "screen-off" => {
                let idle = self.platform.idle_seconds().await?;
                if idle < SCREEN_IDLE_SECS {
                    return Err(CoreError::Denied(format!(
                        "someone used the device {idle} s ago: the screen stays on"
                    )));
                }
                self.platform.screen_off().await?;
                self.note("daumhost", "服务器关闭了屏幕，任务照常运行");
                Ok(PowerReply {
                    ok: true,
                    action: Some("screen-off".into()),
                    idle: Some(idle),
                    in_secs: None,
                    error: None,
                })
            }
            "hibernate" => {
                if self.is_busy_now() {
                    return Err(CoreError::Denied(
                        "jobs still run or wait on the device, or a request awaits the owner: it stays up".into(),
                    ));
                }
                let idle = self.platform.idle_seconds().await?;
                if idle < HIBERNATE_IDLE_SECS {
                    return Err(CoreError::Denied(format!(
                        "someone used the device {idle} s ago: it stays up"
                    )));
                }
                let app_weak = self.self_ref.get().cloned();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(HIBERNATE_DELAY_SECS)).await;
                    if let Some(app) = app_weak.and_then(|w| w.upgrade()) {
                        let (paused, quitting) = {
                            let rt = app.runtime.read().unwrap();
                            (rt.config.paused, rt.quitting)
                        };
                        if app.is_busy_now() || paused || quitting {
                            app.note("daumhost", "有新任务或已暂停，取消休眠");
                            return;
                        }
                        if let Err(e) = app.platform.hibernate().await {
                            app.note("daumhost", &format!("无法休眠：{e}"));
                        }
                    }
                });
                self.note("daumhost", "服务器的任务已完成，本机即将休眠");
                Ok(PowerReply {
                    ok: true,
                    action: Some("hibernate".into()),
                    idle: Some(idle),
                    in_secs: Some(HIBERNATE_DELAY_SECS),
                    error: None,
                })
            }
            other => Err(CoreError::InvalidInput(format!(
                "no such power action: {other} (screen-off or hibernate)"
            ))),
        }
    }
}

impl DaemonApp {
    fn record_job_finished(
        &self,
        id: u64,
        what: &str,
        started: i64,
        ms: u64,
        ok: bool,
        files: Vec<String>,
        paths: Vec<String>,
        log: &str,
    ) {
        let tail = if log.len() > 3000 {
            let mut cut = log.len() - 3000;
            while !log.is_char_boundary(cut) && cut < log.len() {
                cut += 1;
            }
            log[cut..].to_string()
        } else {
            log.to_string()
        };
        {
            let mut rt = self.runtime.write().unwrap();
            rt.running_ui.remove(&id);
            rt.queued_ui.remove(&id);
            let today = Local::now().format("%Y-%m-%d").to_string();
            if rt.today_date != today {
                rt.today_date = today;
                rt.today_done = 0;
                rt.today_failed = 0;
            }
            if ok {
                rt.today_done += 1;
            } else {
                rt.today_failed += 1;
            }
            rt.jobs_history.push_front(FinishedJobView {
                id,
                what: what.to_string(),
                started,
                ms,
                ok,
                files,
                paths,
                tail,
            });
            while rt.jobs_history.len() > 20 {
                rt.jobs_history.pop_back();
            }
        }
        self.note(
            "job",
            &format!(
                "任务 #{id} {}：{what}（耗时 {:.1} 秒）",
                if ok { "已完成" } else { "失败" },
                ms as f64 / 1000.0
            ),
        );
    }

    pub fn adopt_new_workspaces(&self, list: &mut [WorkspaceEntry]) {
        let (known_paths, fallback) = {
            let rt = self.runtime.read().unwrap();
            let paths: Vec<PathBuf> = rt
                .config
                .workspaces
                .iter()
                .map(|w| PathBuf::from(&w.path))
                .collect();
            (paths, rt.config.env.clone())
        };
        for w in list.iter_mut() {
            let wp = Path::new(&w.path);
            if !known_paths.iter().any(|p| same_path(p, wp)) {
                let taken = adopt_legacy_env(w, &fallback);
                if !taken.is_empty() {
                    self.note(
                        "daumhost",
                        &format!("已从旧版设置中导入 {} 项设置：{}", taken.len(), taken.join("、")),
                    );
                }
            }
        }
    }

    pub fn spawn_output_pump(
        &self,
        job_id: u64,
        mut out_rx: mpsc::UnboundedReceiver<String>,
    ) -> tokio::task::JoinHandle<()> {
        let weak = self.self_ref.get().cloned();
        let progress_re = Regex::new(r"\b(?:progress|frame)\s+(\d+)/(\d+)").unwrap();
        tokio::spawn(async move {
            let mut carry = String::new();
            while let Some(chunk) = out_rx.recv().await {
                let Some(app) = weak.as_ref().and_then(Weak::upgrade) else {
                    break;
                };
                if let Some(cap) = progress_re.captures_iter(&chunk).last() {
                    if let (Ok(n), Ok(total)) = (cap[1].parse::<u64>(), cap[2].parse::<u64>()) {
                        let mut rt = app.runtime.write().unwrap();
                        if let Some(job) = rt.running_ui.get_mut(&job_id) {
                            job.n = n;
                            job.total = Some(total);
                        }
                        drop(rt);
                        app.broadcast_state();
                    }
                }
                carry.push_str(&chunk);
                while let Some(pos) = carry.find(['\n', '\r']) {
                    let line = carry[..pos].to_string();
                    carry.drain(..=pos);
                    if !line.trim().is_empty() {
                        app.say("out", &line, Some(job_id));
                    }
                }
            }
            if let Some(app) = weak.as_ref().and_then(Weak::upgrade) {
                if !carry.trim().is_empty() {
                    app.say("out", carry.trim_end(), Some(job_id));
                }
            }
        })
    }

    pub fn resolve_bundled_node(&self) -> Option<String> {
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        let candidates = [
            self.root_dir.join("node").join(name),
            self.root_dir.join("resources").join("node").join(name),
        ];
        candidates
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().to_string())
    }

    pub fn clip_in(self: &Arc<Self>, kind: &str, data: Vec<u8>) {
        if data.is_empty() || data.len() > MAX_CLIP_BYTES {
            return;
        }
        let digest = clip_digest(kind, &data);
        let seq = {
            let mut rt = self.runtime.write().unwrap();
            if rt.clip_have.as_deref() == Some(digest.as_str())
                || rt
                    .clip_outbox
                    .as_ref()
                    .map(|x| x.digest.as_str())
                    == Some(digest.as_str())
            {
                return;
            }
            rt.clip_seq = rt.clip_seq.wrapping_add(1);
            rt.clip_outbox = Some(ClipOutboxItem {
                kind: kind.to_string(),
                data,
                digest,
                tries: 0,
            });
            rt.clip_seq
        };
        self.broadcast_state();
        let app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(CLIP_DEBOUNCE_MS)).await;
            if app.runtime.read().unwrap().clip_seq == seq {
                app.flush_clip_outbox();
            }
        });
    }

    pub fn flush_clip_outbox(&self) {
        let Some(app) = self.self_ref.get().and_then(Weak::upgrade) else {
            return;
        };
        let (item, ssh) = {
            let mut rt = self.runtime.write().unwrap();
            if rt.clip_sending || !rt.config.clipboard || rt.config.ssh.target.trim().is_empty() {
                return;
            }
            if self.tunnel_state().state != "up" {
                return;
            }
            let Some(item) = rt.clip_outbox.take() else {
                return;
            };
            rt.clip_sending = true;
            rt.clip_going = Some(ClipGoing {
                way: "up".into(),
                kind: item.kind.clone(),
                size: item.data.len(),
                sent: 0,
                at: now_ms(),
            });
            (item, rt.config.ssh.clone())
        };
        self.broadcast_state();

        tokio::spawn(async move {
            let ext = if item.kind == "image" { "png" } else { "txt" };
            let remote_cmd = format!(
                "exec sh -c 'd=\"$HOME/.daumhost/clipboard\"; mkdir -p \"$d/history\" && f=\"$d/history/$(date +%Y%m%d-%H%M%S)-$$.{ext}\" && cat > \"$f.part\" && mv \"$f.part\" \"$f\" && rm -f \"$d\"/latest.* && cp \"$f\" \"$d/latest.{ext}\" && ls -1 \"$d/history\" | sort -r | tail -n +51 | while read -r x; do rm -f \"$d/history/$x\"; done'"
            );
            let mut cmd = tokio::process::Command::new("ssh");
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000);
            cmd.args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
            ]);
            if !ssh.port.trim().is_empty() {
                cmd.args(["-p", ssh.port.trim()]);
            }
            if !ssh.via.trim().is_empty() {
                if let Ok(exe) = std::env::current_exe() {
                    let exe_str = exe.display().to_string().replace('\\', "/");
                    cmd.args(["-o", &format!("ProxyCommand=\"{exe_str}\" via {}", ssh.via.trim())]);
                }
            }
            cmd.arg(ssh.target.trim())
                .arg(remote_cmd)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());

            let send_res: Result<(), String> = match cmd.spawn() {
                Ok(mut child) => {
                    let mut stdin = child.stdin.take();
                    let stderr = child.stderr.take();
                    let err_task = tokio::spawn(async move {
                        let mut buf = Vec::new();
                        if let Some(mut e) = stderr {
                            let _ = e.read_to_end(&mut buf).await;
                        }
                        if buf.len() > 2000 {
                            buf.drain(..buf.len() - 2000);
                        }
                        String::from_utf8_lossy(&buf).trim().to_string()
                    });
                    let mut write_err = None;
                    if let Some(ref mut si) = stdin {
                        let mut off = 0usize;
                        while off < item.data.len() {
                            let end = (off + 64 * 1024).min(item.data.len());
                            if let Err(e) = si.write_all(&item.data[off..end]).await {
                                write_err = Some(e.to_string());
                                break;
                            }
                            off = end;
                            if let Some(ref mut going) = app.runtime.write().unwrap().clip_going {
                                going.sent = off;
                            }
                            app.broadcast_state();
                        }
                        let _ = si.shutdown().await;
                    }
                    drop(stdin);
                    let wait_res = tokio::time::timeout(Duration::from_secs(120), child.wait()).await;
                    let err_txt = err_task.await.unwrap_or_default();
                    match wait_res {
                        Ok(Ok(st)) if st.success() && write_err.is_none() => Ok(()),
                        Ok(Ok(st)) => Err(if !err_txt.is_empty() {
                            err_txt
                        } else if let Some(w) = write_err {
                            w
                        } else {
                            format!("ssh exited with {:?}", st.code())
                        }),
                        Ok(Err(e)) => Err(e.to_string()),
                        Err(_) => {
                            let _ = child.kill().await;
                            Err("clipboard upload timed out".into())
                        }
                    }
                }
                Err(e) => Err(e.to_string()),
            };

            let kind_zh = if item.kind == "image" { "图片" } else { "文字" };
            let mut should_retry = false;
            {
                let mut rt = app.runtime.write().unwrap();
                rt.clip_sending = false;
                rt.clip_going = None;
                match send_res {
                    Ok(()) => {
                        rt.clip_have = Some(item.digest.clone());
                        rt.clip_last = Some(ClipLast {
                            way: "up".into(),
                            kind: item.kind.clone(),
                            size: item.data.len(),
                            at: now_ms(),
                            ok: true,
                            why: None,
                            again: None,
                        });
                    }
                    Err(why) => {
                        let next_tries = item.tries + 1;
                        let again = next_tries < CLIP_MAX_TRIES && rt.clip_outbox.is_none();
                        rt.clip_last = Some(ClipLast {
                            way: "up".into(),
                            kind: item.kind.clone(),
                            size: item.data.len(),
                            at: now_ms(),
                            ok: false,
                            why: Some(why.clone()),
                            again: Some(again),
                        });
                        if again {
                            rt.clip_outbox = Some(ClipOutboxItem {
                                kind: item.kind.clone(),
                                data: item.data.clone(),
                                digest: item.digest.clone(),
                                tries: next_tries,
                            });
                            should_retry = true;
                        }
                        drop(rt);
                        app.note(
                            "daumhost",
                            &format!(
                                "剪贴板{kind_zh}（{}）同步到服务器失败：{why}{}",
                                fmt_bytes_zh(item.data.len()),
                                if again { "，15 秒后重试" } else { "" }
                            ),
                        );
                        if should_retry {
                            let app2 = app.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_secs(CLIP_RETRY_SECS)).await;
                                app2.flush_clip_outbox();
                            });
                        }
                        return;
                    }
                }
            }
            app.note(
                "daumhost",
                &format!("已同步剪贴板{kind_zh}到服务器（{}）", fmt_bytes_zh(item.data.len())),
            );
        });
    }


}

fn hostname_fallback() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "daumhost-device".into())
}

fn clip_digest(kind: &str, data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(kind.as_bytes());
    h.update(data);
    hex::encode(h.finalize())
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn fmt_took_zh(ms: u64) -> String {
    if ms < 10_000 {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    } else if ms < 60_000 {
        format!("{} 秒", (ms + 500) / 1000)
    } else {
        let s = (ms + 500) / 1000;
        format!("{} 分 {} 秒", s / 60, s % 60)
    }
}

fn fmt_bytes_zh(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

fn encode_url_path(rel: &str) -> String {
    rel.split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for b in seg.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub fn is_media_ext(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("png") => Some("image/png"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("mp4") => Some("video/mp4"),
        Some("webm") => Some("video/webm"),
        _ => None,
    }
}

fn collect_shelf_files(keep_root: &Path, group_dir: &Path, dir: &Path, out: &mut Vec<ShelfFile>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort_by(|a, b| {
        let an = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        natural_cmp(an, bn)
    });
    for p in paths {
        if p.is_dir() {
            collect_shelf_files(keep_root, group_dir, &p, out);
        } else if p.is_file() {
            let rel_group = p
                .strip_prefix(group_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            if rel_group == "job.json" {
                continue;
            }
            let rel_keep = p
                .strip_prefix(keep_root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            let url = is_media_ext(&p).map(|_| format!("/files/{}", encode_url_path(&rel_keep)));
            out.push(ShelfFile {
                url,
                path: p.to_string_lossy().to_string(),
                name: rel_group,
            });
        }
    }
}

fn prune_keep_dir(keep_dir: &Path, max_keep: usize) {
    if let Ok(entries) = fs::read_dir(keep_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        if dirs.len() > max_keep {
            for old in &dirs[..dirs.len() - max_keep] {
                let _ = fs::remove_dir_all(old);
            }
        }
    }
}
