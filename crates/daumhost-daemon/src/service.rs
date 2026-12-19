use async_trait::async_trait;
use base64::Engine;
use chrono::Local;
use daumhost_core::approval::{
    matches_shell_rule, new_manage_pending, new_shell_pending, shell_mode, validate_shell_request,
    ApprovalQueue, ManagePendingItem, OpenedFolders, ShellPendingItem,
};
use daumhost_core::config::{AppConfig, ManageMode, ShellRule, WorkspaceEntry};
use daumhost_core::device::{DeviceDescriptor, DeviceId, DeviceIdentity, DeviceRegistry, DeviceRole};
use daumhost_core::update::{apply_github_update, check_github_releases, has_rollback_backup, rollback_last_update, UpdateApplyOutcome, UpdateCandidate, DEFAULT_GITHUB_API, DEFAULT_GITHUB_REPO};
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
    is_valid_name, list_folder, missing_env, offer_workspaces, plan_workspace_change,
    resolve_workspaces, uploadable, within_path,
};
use daumhost_platform::{PlatformAdapter, TelemetrySnapshot};
use daumhost_transport::relay::{RelayEvent, RelayPeer, RelaySupervisor, TransportStatus};
use daumhost_transport::ssh_tunnel::{SshTunnelSupervisor, TunnelEvent, TunnelState};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, watch};

const SCREEN_IDLE_SECS: u64 = 60;
const HIBERNATE_IDLE_SECS: u64 = 300;
const HIBERNATE_DELAY_SECS: u64 = 5;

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
}

pub struct DaemonApp {
    #[allow(dead_code)]
    pub root_dir: PathBuf,
    #[allow(dead_code)]
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub jobs_dir: PathBuf,
    pub keep_dir: PathBuf,
    pub shell_token: String,
    pub boot_id: String,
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

        let (sse_tx, _) = broadcast::channel(64);
        let today_date = Local::now().format("%Y-%m-%d").to_string();

        let app = Arc::new(Self {
            root_dir,
            data_dir,
            config_path,
            log_path,
            jobs_dir,
            keep_dir,
            shell_token: uuid::Uuid::new_v4().simple().to_string(),
            boot_id: uuid::Uuid::new_v4().simple().to_string()[..16].to_string(),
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
                    t: now_ms(),
                    cpu: vec![initial_sample.cpu_pct],
                    mem: vec![initial_sample.mem_pct],
                    gpu: initial_sample.gpu_pct.map(|g| vec![g]),
                    cpu_name: initial_sample.cpu_name,
                    cores: initial_sample.cores,
                    mem_total: initial_sample.mem_total,
                    gpu_name: initial_sample.gpu_name,
                },
                shelf: Vec::new(),
                worker_error: None,
                quitting: false,
                update: UpdateRuntimeState {
                    state: "idle".into(),
                    at: None,
                    message: String::new(),
                    available: None,
                    rollback_version,
                },
            }),
            sse_tx,
        });
        app.restock_shelf();
        app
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
                    TunnelEvent::Up { .. } => app.broadcast_state(),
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

    pub async fn check_for_updates(&self) -> CoreResult<Option<UpdateCandidate>> {
        let (channel, repo) = {
            let mut rt = self.runtime.write().unwrap();
            rt.update.state = "checking".into();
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
                let msg = format!("当前已是最新{} ({current_ver})", if channel == daumhost_core::update::UpdateChannel::Preview { "预览版" } else { "稳定版" });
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

    pub async fn apply_pending_update(&self) -> CoreResult<UpdateApplyOutcome> {
        let candidate = {
            let rt = self.runtime.read().unwrap();
            rt.update.available.clone()
        }
        .ok_or_else(|| CoreError::InvalidInput("请先检查更新并确认有可用版本".into()))?;

        {
            let mut rt = self.runtime.write().unwrap();
            rt.update.state = "installing".into();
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
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let current_ver = env!("CARGO_PKG_VERSION");

        let outcome = apply_github_update(
            &client,
            &candidate,
            &install_dir,
            &self.data_dir,
            current_ver,
            &pubkey,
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
            Ok(res) => {
                let rb = has_rollback_backup(&self.data_dir);
                {
                    let mut rt = self.runtime.write().unwrap();
                    rt.update.state = if res.rolled_back { "rolled_back" } else { "installed" }.into();
                    rt.update.at = Some(now_ms());
                    rt.update.message = res.message.clone();
                    rt.update.rollback_version = rb;
                    if !res.rolled_back {
                        rt.update.available = None;
                    }
                }
                self.note("update", &res.message);
                Ok(res)
            }
            Err(e) => {
                let msg = format!("更新失败：{e}");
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

    pub fn rollback_update(&self) -> CoreResult<String> {
        let install_dir = std::env::var("DAUMHOST_UPDATE_INSTALL_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root_dir.clone());
        let from_ver = rollback_last_update(&install_dir, &self.data_dir)?;
        let msg = format!("已手动回滚至版本 {from_ver}");
        {
            let mut rt = self.runtime.write().unwrap();
            rt.update.state = "rolled_back".into();
            rt.update.at = Some(now_ms());
            rt.update.message = msg.clone();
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
        if let Ok(json) = serde_json::to_string(&self.ui_state_json()) {
            let _ = self.sse_tx.send(format!("data: {json}\n\n"));
        }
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
            dirs.sort();
            dirs.reverse();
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
                let at = meta
                    .get("at")
                    .and_then(|v| v.as_i64())
                    .unwrap_or_else(now_ms);
                let ms = meta.get("ms").and_then(|v| v.as_u64());
                let what = meta
                    .get("preset")
                    .and_then(|p| p.as_str())
                    .map(|p| {
                        let ws = meta.get("workspace").and_then(|w| w.as_str()).unwrap_or("");
                        format!("{ws}/{p}")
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
            "today": { "done": done, "failed": failed },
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
            "elevate": { "on": cfg!(windows), "admin": self.admin },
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
            "version": { "name": env!("CARGO_PKG_VERSION"), "kind": "rust-daemon" },
            "autoUpdate": rt.config.auto_update,
            "clipboard": { "on": rt.config.clipboard, "last": null, "going": null, "waiting": null },
            "theme": rt.config.theme,
            "paths": { "log": self.log_path.to_string_lossy() },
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
                    self.broadcast_state();
                    let decision = self
                        .shell_approvals
                        .ask(pid, pending_item, cancel.clone())
                        .await?;
                    self.broadcast_state();
                    match decision.as_deref() {
                        Some("once") | Some("remember") => {
                            approval = Some("manual");
                        }
                        _ => {
                            return Err(CoreError::Denied(
                                "Shell approval denied, expired or cancelled".into(),
                            ));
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
                    .inspect_err(|_| {
                        self.runtime.write().unwrap().queued_ui.remove(&id);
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
                let _ = events.send(StreamEvent::Started);
                self.note("shell", &format!("开始执行任务 #{id}：{what} ({})", approval.unwrap_or("manual")));

                let env = chosen_ws.map(|w| w.env).unwrap_or_default();
                let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
                let log_drain = tokio::spawn(async move {
                    while out_rx.recv().await.is_some() {}
                });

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

                let (w_initial, _, _, _) = prepare()?;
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
                    .inspect_err(|_| {
                        self.runtime.write().unwrap().queued_ui.remove(&id);
                        self.broadcast_state();
                    })?;

                let (w, p, argv, env) = prepare()?;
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
                let _ = events.send(StreamEvent::Started);
                self.note("job", &format!("开始执行任务 #{id}：{what}"));

                let cwd = PathBuf::from(fill_vars(
                    p.cwd.as_deref().unwrap_or("{workspace}"),
                    &job_dir_str,
                    &w.path,
                ));
                let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
                let progress_re = Regex::new(r"\b(?:progress|frame)\s+(\d+)/(\d+)").unwrap();
                let log_task = tokio::spawn(async move {
                    while let Some(chunk) = out_rx.recv().await {
                        let _ = progress_re.captures(&chunk);
                    }
                });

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
            self.broadcast_state();
            let decision = self.manage_approvals.ask(pid, item, cancel).await?;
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
            self.broadcast_state();
            let decision = self.manage_approvals.ask(pid, item, cancel).await?;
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
                self.platform.set_clipboard_text(&text).await?;
                Ok(ClipSetReply {
                    ok: true,
                    kind: Some("text".into()),
                    size: Some(text.len()),
                    error: None,
                })
            }
            ClipSetRequest::Image { data } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| CoreError::InvalidInput(format!("invalid image base64: {e}")))?;
                if bytes.is_empty() || bytes.len() > MAX_CLIP_BYTES {
                    return Err(CoreError::InvalidInput("clipboard image empty or over 20 MB".into()));
                }
                self.platform.set_clipboard_image(&bytes).await?;
                Ok(ClipSetReply {
                    ok: true,
                    kind: Some("image".into()),
                    size: Some(bytes.len()),
                    error: None,
                })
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
                let platform = self.platform.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(HIBERNATE_DELAY_SECS)).await;
                    let _ = platform.hibernate().await;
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
            let set: std::collections::HashSet<String> =
                rt.config.workspaces.iter().map(|w| w.path.clone()).collect();
            (set, rt.config.env.clone())
        };
        for w in list.iter_mut() {
            if !known_paths.contains(&w.path) {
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

    pub fn add_shell_rule(&self, rule: ShellRule) {
        let mut rt = self.runtime.write().unwrap();
        if !rt.config.shell.rules.contains(&rule) {
            rt.config.shell.rules.push(rule);
            let _ = self.save_config_locked(&rt.config);
        }
    }
}

fn hostname_fallback() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "daumhost-device".into())
}

fn is_media_ext(path: &Path) -> Option<&'static str> {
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
    paths.sort();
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
            let url = is_media_ext(&p).map(|_| format!("/files/{rel_keep}"));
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
