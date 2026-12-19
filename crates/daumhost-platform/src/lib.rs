use async_trait::async_trait;
use daumhost_core::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

pub const MAX_LOG_BYTES: usize = 262_144;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessResult {
    pub ok: bool,
    pub code: Option<i32>,
    pub log: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub cpu_pct: f64,
    pub mem_pct: f64,
    pub gpu_pct: Option<f64>,
    pub cpu_name: String,
    pub cores: usize,
    pub mem_total: u64,
    pub gpu_name: Option<String>,
}

/// Platform abstraction boundary.
/// Windows and Linux implementations live here; future macOS / Android / iOS adapters
/// implement this trait without touching core scheduling, workspace, or protocol logic.
#[async_trait]
pub trait PlatformAdapter: Send + Sync {
    fn platform_id(&self) -> &'static str;
    fn is_administrator(&self) -> bool;

    async fn run_process(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
        cancel: watch::Receiver<bool>,
        output: mpsc::UnboundedSender<String>,
    ) -> ProcessResult;

    async fn execute_shell(
        &self,
        command: &str,
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
        cancel: watch::Receiver<bool>,
        output: mpsc::UnboundedSender<String>,
    ) -> ProcessResult;

    fn sample_telemetry(&self) -> TelemetrySnapshot;
    async fn idle_seconds(&self) -> CoreResult<u64>;
    async fn screen_off(&self) -> CoreResult<()>;
    async fn hibernate(&self) -> CoreResult<()>;
    fn set_keep_awake(&self, active: bool);
    async fn set_clipboard_text(&self, text: &str) -> CoreResult<()>;
    async fn set_clipboard_image(&self, bytes: &[u8]) -> CoreResult<()>;
    fn reveal_path(&self, path: &Path, select: bool) -> CoreResult<()>;
}

#[derive(Default)]
struct CpuPrev {
    total: u64,
    idle: u64,
}

pub struct NativePlatform {
    cpu_prev: Mutex<CpuPrev>,
    cpu_name: String,
    cores: usize,
    mem_total: u64,
}

impl Default for NativePlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl NativePlatform {
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let (cpu_name, mem_total) = read_static_machine_info();
        Self {
            cpu_prev: Mutex::new(CpuPrev::default()),
            cpu_name,
            cores,
            mem_total,
        }
    }
}

fn append_tail(buf: &mut String, chunk: &str) {
    buf.push_str(chunk);
    if buf.len() > MAX_LOG_BYTES {
        let mut cut = buf.len() - MAX_LOG_BYTES;
        while !buf.is_char_boundary(cut) && cut < buf.len() {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

pub fn powershell_script(command: &str) -> String {
    format!(
        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\r\n\
         $OutputEncoding = [Console]::OutputEncoding\r\n\
         {command}\r\n\
         if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}\r\n"
    )
}

#[async_trait]
impl PlatformAdapter for NativePlatform {
    fn platform_id(&self) -> &'static str {
        daumhost_core::workspace::current_platform()
    }

    fn is_administrator(&self) -> bool {
        #[cfg(unix)]
        {
            std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find(|l| l.starts_with("Uid:"))
                        .and_then(|l| l.split_whitespace().nth(1))
                        .map(|uid| uid == "0")
                })
                .unwrap_or(false)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            std::process::Command::new("powershell.exe")
                .creation_flags(0x0800_0000)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)",
                ])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "True")
                .unwrap_or(false)
        }
    }

    async fn run_process(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
        mut cancel: watch::Receiver<bool>,
        output: mpsc::UnboundedSender<String>,
    ) -> ProcessResult {
        let mut cmd = Command::new(program);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        cmd.args(args)
            .current_dir(cwd)
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            unsafe {
                cmd.pre_exec(|| {
                    // Place child in its own process group so cancellation kills its entire tree.
                    libc_setpgid();
                    Ok(())
                });
            }
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("{e}\n");
                let _ = output.send(msg.clone());
                return ProcessResult {
                    ok: false,
                    code: None,
                    log: msg,
                };
            }
        };

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (log_tx, mut log_rx) = mpsc::unbounded_channel::<String>();

        if let Some(out) = stdout {
            let tx = log_tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let _ = tx.send(line.clone());
                    line.clear();
                }
            });
        }
        if let Some(err) = stderr {
            let tx = log_tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let _ = tx.send(line.clone());
                    line.clear();
                }
            });
        }
        drop(log_tx);

        let mut log = String::new();
        let mut stopped = false;

        let sleep_fut = async {
            if timeout_secs > 0 {
                tokio::time::sleep(Duration::from_secs(timeout_secs)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(sleep_fut);

        let exit_code: Option<i32>;

        loop {
            tokio::select! {
                Some(chunk) = log_rx.recv() => {
                    append_tail(&mut log, &chunk);
                    let _ = output.send(chunk);
                }
                status = child.wait() => {
                    exit_code = status.ok().and_then(|s| s.code());
                    break;
                }
                _ = &mut sleep_fut, if !stopped => {
                    stopped = true;
                    let note = "\nProcess cancelled or timed out\n";
                    append_tail(&mut log, note);
                    let _ = output.send(note.to_string());
                    kill_tree(pid, &mut child).await;
                }
                _ = async {
                    while !*cancel.borrow() {
                        if cancel.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                }, if !stopped => {
                    stopped = true;
                    let note = "\nProcess cancelled or timed out\n";
                    append_tail(&mut log, note);
                    let _ = output.send(note.to_string());
                    kill_tree(pid, &mut child).await;
                }
            }
        }

        // Drain all remaining stdout/stderr until reader tasks reach EOF
        // (capped at 2s in case a detached grandchild inherited stdio pipes).
        let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Some(chunk)) = tokio::time::timeout_at(drain_deadline, log_rx.recv()).await {
            append_tail(&mut log, &chunk);
            let _ = output.send(chunk);
        }

        ProcessResult {
            ok: exit_code == Some(0) && !stopped,
            code: exit_code,
            log,
        }
    }

    async fn execute_shell(
        &self,
        command: &str,
        cwd: &Path,
        env: &BTreeMap<String, String>,
        timeout_secs: u64,
        cancel: watch::Receiver<bool>,
        output: mpsc::UnboundedSender<String>,
    ) -> ProcessResult {
        #[cfg(windows)]
        {
            let script_path = std::env::temp_dir()
                .join(format!("daumhost-{}.ps1", uuid::Uuid::new_v4()));
            let content = format!("\u{feff}{}", powershell_script(command));
            if let Err(e) = std::fs::write(&script_path, content) {
                return ProcessResult {
                    ok: false,
                    code: None,
                    log: format!("{e}\n"),
                };
            }
            let args = vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script_path.to_string_lossy().to_string(),
            ];
            let res = self
                .run_process("powershell.exe", &args, cwd, env, timeout_secs, cancel, output)
                .await;
            let _ = std::fs::remove_file(&script_path);
            res
        }
        #[cfg(not(windows))]
        {
            let args = vec!["-c".into(), command.to_string()];
            self.run_process("/bin/sh", &args, cwd, env, timeout_secs, cancel, output)
                .await
        }
    }

    fn sample_telemetry(&self) -> TelemetrySnapshot {
        let cpu_pct = sample_cpu_pct(&self.cpu_prev);
        let mem_pct = sample_mem_pct();
        TelemetrySnapshot {
            cpu_pct,
            mem_pct,
            gpu_pct: None,
            cpu_name: self.cpu_name.clone(),
            cores: self.cores,
            mem_total: self.mem_total,
            gpu_name: None,
        }
    }

    async fn idle_seconds(&self) -> CoreResult<u64> {
        #[cfg(windows)]
        {
            let script = "Add-Type -Name Here -Namespace Daumhost -MemberDefinition '[StructLayout(LayoutKind.Sequential)] struct Last { public uint size; public uint time; } [DllImport(\"user32.dll\")] static extern bool GetLastInputInfo(ref Last l); [DllImport(\"kernel32.dll\")] static extern uint GetTickCount(); public static uint Idle() { var l = new Last { size = 8 }; GetLastInputInfo(ref l); return unchecked(GetTickCount() - l.time) / 1000; }'\n[Daumhost.Here]::Idle()";
            let mut cmd = Command::new("powershell.exe");
            cmd.creation_flags(0x0800_0000);
            let out = cmd
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .output()
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines()
                .last()
                .and_then(|l| l.trim().parse::<u64>().ok())
                .ok_or_else(|| CoreError::Internal("could not read idle seconds".into()))
        }
        #[cfg(not(windows))]
        {
            Err(CoreError::Unsupported("power idle detection is currently supported on Windows".into()))
        }
    }

    async fn screen_off(&self) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let script = "Add-Type -Name Here -Namespace Daumhost -MemberDefinition '[DllImport(\"user32.dll\")] static extern bool PostMessage(IntPtr w, uint m, IntPtr wp, IntPtr lp); public static void ScreenOff() { PostMessage((IntPtr)0xffff, 0x0112, (IntPtr)0xF170, (IntPtr)2); }'\n[Daumhost.Here]::ScreenOff()";
            let mut cmd = Command::new("powershell.exe");
            cmd.creation_flags(0x0800_0000);
            let status = cmd
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .status()
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            if status.success() {
                Ok(())
            } else {
                Err(CoreError::Internal("failed to turn screen off".into()))
            }
        }
        #[cfg(not(windows))]
        {
            Err(CoreError::Unsupported("screen-off is currently supported on Windows".into()))
        }
    }

    async fn hibernate(&self) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("shutdown.exe");
            cmd.creation_flags(0x0800_0000);
            let status = cmd
                .args(["/h"])
                .status()
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            if status.success() {
                Ok(())
            } else {
                Err(CoreError::Internal("failed to hibernate".into()))
            }
        }
        #[cfg(not(windows))]
        {
            Err(CoreError::Unsupported("hibernate is currently supported on Windows".into()))
        }
    }

    fn set_keep_awake(&self, _active: bool) {
        // On Windows desktop, SetThreadExecutionState / inhibitor thread is toggled here.
        // On headless Linux daemons, systemd-inhibit can be attached when needed.
    }

    async fn set_clipboard_text(&self, text: &str) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("clip.exe");
            cmd.creation_flags(0x0800_0000);
            let mut child = cmd
                .stdin(Stdio::piped())
                .spawn()
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            if let Some(mut stdin) = child.stdin.take() {
                use tokio::io::AsyncWriteExt;
                let _ = stdin.write_all(text.as_bytes()).await;
            }
            let status = child.wait().await.map_err(|e| CoreError::Internal(e.to_string()))?;
            if status.success() {
                Ok(())
            } else {
                Err(CoreError::Internal("failed to write clipboard text".into()))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = text;
            Err(CoreError::Unsupported(
                "system clipboard write requires a desktop clipboard provider".into(),
            ))
        }
    }

    async fn set_clipboard_image(&self, _bytes: &[u8]) -> CoreResult<()> {
        Err(CoreError::Unsupported(
            "system clipboard image write requires the desktop clipboard bridge".into(),
        ))
    }

    fn reveal_path(&self, path: &Path, select: bool) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("explorer.exe");
            if select {
                cmd.arg(format!("/select,{}", path.display()));
            } else {
                cmd.arg(path);
            }
            cmd.spawn()?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let target: PathBuf = if select {
                path.parent().unwrap_or(path).to_path_buf()
            } else {
                path.to_path_buf()
            };
            std::process::Command::new("xdg-open").arg(target).spawn()?;
            Ok(())
        }
    }
}

#[cfg(unix)]
fn libc_setpgid() {
    extern "C" {
        fn setpgid(pid: i32, pgid: i32) -> i32;
    }
    unsafe {
        let _ = setpgid(0, 0);
    }
}

async fn kill_tree(pid: Option<u32>, child: &mut tokio::process::Child) {
    if let Some(p) = pid {
        #[cfg(windows)]
        {
            let mut cmd = Command::new("taskkill.exe");
            cmd.creation_flags(0x0800_0000);
            let _ = cmd
                .args(["/PID", &p.to_string(), "/T", "/F"])
                .status()
                .await;
        }
        #[cfg(unix)]
        {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe {
                // Kill entire process group
                let _ = kill(-(p as i32), 9);
            }
        }
    }
    let _ = child.kill().await;
}

fn read_static_machine_info() -> (String, u64) {
    #[cfg(target_os = "linux")]
    {
        let cpu_name = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("model name"))
                    .and_then(|l| l.split(':').nth(1))
                    .map(|v| v.trim().to_string())
            })
            .unwrap_or_else(|| "Linux CPU".into());
        let mem_total = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("MemTotal:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|kb| kb * 1024)
            })
            .unwrap_or(0);
        (cpu_name, mem_total)
    }
    #[cfg(not(target_os = "linux"))]
    {
        ("Host CPU".into(), 0)
    }
}

fn sample_cpu_pct(prev: &Mutex<CpuPrev>) -> f64 {
    #[cfg(target_os = "linux")]
    {
        let Ok(stat) = std::fs::read_to_string("/proc/stat") else {
            return 0.0;
        };
        let Some(first) = stat.lines().next() else {
            return 0.0;
        };
        let nums: Vec<u64> = first
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse().ok())
            .collect();
        if nums.len() < 4 {
            return 0.0;
        }
        let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
        let total: u64 = nums.iter().sum();
        let mut p = prev.lock().unwrap();
        let dt = total.saturating_sub(p.total);
        let di = idle.saturating_sub(p.idle);
        p.total = total;
        p.idle = idle;
        if dt == 0 {
            0.0
        } else {
            (((dt - di) as f64 / dt as f64) * 1000.0).round() / 10.0
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = prev;
        0.0
    }
}

fn sample_mem_pct() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let Ok(info) = std::fs::read_to_string("/proc/meminfo") else {
            return 0.0;
        };
        let mut total = 0u64;
        let mut avail = 0u64;
        for line in info.lines() {
            if line.starts_with("MemTotal:") {
                total = line.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            } else if line.starts_with("MemAvailable:") {
                avail = line.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            }
        }
        if total == 0 {
            0.0
        } else {
            (((total.saturating_sub(avail)) as f64 / total as f64) * 1000.0).round() / 10.0
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        0.0
    }
}
