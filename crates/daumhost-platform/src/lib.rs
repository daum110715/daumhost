use async_trait::async_trait;
use daumhost_core::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncReadExt;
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

#[derive(Default)]
struct GpuProbeState {
    disabled: bool,
    name: Option<String>,
}

pub struct NativePlatform {
    cpu_prev: Mutex<CpuPrev>,
    cpu_name: String,
    cores: usize,
    mem_total: u64,
    gpu_state: Mutex<GpuProbeState>,
    awake_tx: OnceLock<std::sync::mpsc::Sender<bool>>,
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
            gpu_state: Mutex::new(GpuProbeState::default()),
            awake_tx: OnceLock::new(),
        }
    }
}

async fn read_pipe_chunks<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    tx: mpsc::UnboundedSender<String>,
) {
    let mut buf = [0u8; 4096];
    let mut pending = Vec::<u8>::new();
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let slice = &buf[..n];
                let mut i = 0;
                while i < slice.len() {
                    let b = slice[i];
                    pending.push(b);
                    if b == b'\n' || b == b'\r' {
                        let s = String::from_utf8_lossy(&pending).into_owned();
                        let _ = tx.send(s);
                        pending.clear();
                    }
                    i += 1;
                }
                if pending.len() >= 1024 {
                    // Avoid splitting a trailing multi-byte UTF-8 sequence when flushing mid-line
                    let s = String::from_utf8_lossy(&pending).into_owned();
                    let _ = tx.send(s);
                    pending.clear();
                }
            }
            Err(_) => break,
        }
    }
    if !pending.is_empty() {
        let s = String::from_utf8_lossy(&pending).into_owned();
        let _ = tx.send(s);
    }
}

#[cfg(windows)]
fn encode_powershell_command(script: &str) -> String {
    use base64::Engine;
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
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
            use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
            use windows_sys::Win32::Security::{
                GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
            };
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
            unsafe {
                let mut token: HANDLE = std::ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return false;
                }
                let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
                let mut ret_len = 0u32;
                let ok = GetTokenInformation(
                    token,
                    TokenElevation,
                    (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut ret_len,
                );
                let _ = CloseHandle(token);
                ok != 0 && elevation.TokenIsElevated != 0
            }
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
            tokio::spawn(read_pipe_chunks(out, tx));
        }
        if let Some(err) = stderr {
            let tx = log_tx.clone();
            tokio::spawn(read_pipe_chunks(err, tx));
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
        let (gpu_pct, gpu_name) = sample_gpu(&self.gpu_state);
        TelemetrySnapshot {
            cpu_pct,
            mem_pct,
            gpu_pct,
            cpu_name: self.cpu_name.clone(),
            cores: self.cores,
            mem_total: self.mem_total,
            gpu_name,
        }
    }

    async fn idle_seconds(&self) -> CoreResult<u64> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::SystemInformation::GetTickCount;
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
            unsafe {
                let mut lii = LASTINPUTINFO {
                    cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                    dwTime: 0,
                };
                if GetLastInputInfo(&mut lii) == 0 {
                    return Err(CoreError::Internal("could not read idle seconds".into()));
                }
                let elapsed_ms = GetTickCount().wrapping_sub(lii.dwTime);
                Ok((elapsed_ms / 1000) as u64)
            }
        }
        #[cfg(not(windows))]
        {
            Err(CoreError::Unsupported("power idle detection is currently supported on Windows".into()))
        }
    }

    async fn screen_off(&self) -> CoreResult<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
            unsafe {
                let broadcast = 0xffffusize as HWND;
                let ok = PostMessageW(broadcast, 0x0112, 0xF170, 2);
                if ok != 0 {
                    Ok(())
                } else {
                    Err(CoreError::Internal("failed to turn screen off".into()))
                }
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

    fn set_keep_awake(&self, active: bool) {
        #[cfg(windows)]
        {
            let tx = self.awake_tx.get_or_init(|| {
                let (tx, rx) = std::sync::mpsc::channel::<bool>();
                std::thread::spawn(move || {
                    use windows_sys::Win32::System::Power::{
                        SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
                    };
                    let mut hold = false;
                    loop {
                        match rx.recv() {
                            Ok(next) => {
                                if next != hold {
                                    hold = next;
                                    unsafe {
                                        if hold {
                                            SetThreadExecutionState(
                                                ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
                                            );
                                        } else {
                                            SetThreadExecutionState(ES_CONTINUOUS);
                                        }
                                    }
                                }
                            }
                            Err(_) => {
                                if hold {
                                    unsafe {
                                        SetThreadExecutionState(ES_CONTINUOUS);
                                    }
                                }
                                break;
                            }
                        }
                    }
                });
                tx
            });
            let _ = tx.send(active);
        }
        #[cfg(not(windows))]
        {
            let _ = active;
        }
    }

    async fn set_clipboard_text(&self, text: &str) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let owned = text.replace("\r\n", "\n").replace('\n', "\r\n");
            tokio::task::spawn_blocking(move || set_win32_clipboard_text(&owned))
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?
        }
        #[cfg(not(windows))]
        {
            let _ = text;
            Err(CoreError::Unsupported(
                "system clipboard write requires a desktop clipboard provider".into(),
            ))
        }
    }

    async fn set_clipboard_image(&self, bytes: &[u8]) -> CoreResult<()> {
        #[cfg(windows)]
        {
            let tmp_path = std::env::temp_dir()
                .join(format!("daumhost-clip-{}.png", uuid::Uuid::new_v4()));
            std::fs::write(&tmp_path, bytes)
                .map_err(|e| CoreError::Internal(format!("write temp clipboard image: {e}")))?;
            let path_escaped = tmp_path.to_string_lossy().replace('\'', "''");
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n\
                 $bytes = [System.IO.File]::ReadAllBytes('{path_escaped}')\n\
                 $ms = New-Object System.IO.MemoryStream(,$bytes)\n\
                 $img = [System.Drawing.Image]::FromStream($ms)\n\
                 $do = New-Object System.Windows.Forms.DataObject\n\
                 $do.SetImage($img)\n\
                 $do.SetData('PNG', $false, (New-Object System.IO.MemoryStream(,$bytes)))\n\
                 $do.SetData('DaumHost.Clip', $false, [byte[]]@(1))\n\
                 [System.Windows.Forms.Clipboard]::SetDataObject($do, $true)\n\
                 $img.Dispose()\n\
                 $ms.Dispose()\n"
            );
            let encoded = encode_powershell_command(&script);
            let mut cmd = Command::new("powershell.exe");
            cmd.creation_flags(0x0800_0000);
            let status = cmd
                .args([
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-STA",
                    "-EncodedCommand",
                    &encoded,
                ])
                .status()
                .await
                .map_err(|e| CoreError::Internal(e.to_string()))?;
            let _ = std::fs::remove_file(&tmp_path);
            if status.success() {
                Ok(())
            } else {
                Err(CoreError::Internal("failed to write clipboard image".into()))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = bytes;
            Err(CoreError::Unsupported(
                "system clipboard image write requires a desktop clipboard provider".into(),
            ))
        }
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

#[cfg(windows)]
fn set_win32_clipboard_text(text: &str) -> CoreResult<()> {
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };

    const CF_UNICODETEXT: u32 = 13;
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * 2;
    let marker_name: Vec<u16> = "DaumHost.Clip\0".encode_utf16().collect();

    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(CoreError::Internal("OpenClipboard failed".into()));
        }
        let res = (|| {
            if EmptyClipboard() == 0 {
                return Err(CoreError::Internal("EmptyClipboard failed".into()));
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                return Err(CoreError::Internal("GlobalAlloc failed".into()));
            }
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                return Err(CoreError::Internal("GlobalLock failed".into()));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), ptr.cast::<u8>(), byte_len);
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem as HANDLE).is_null() {
                let _ = GlobalFree(hmem);
                return Err(CoreError::Internal("SetClipboardData failed".into()));
            }
            let fmt = RegisterClipboardFormatW(marker_name.as_ptr());
            if fmt != 0 {
                let hmark = GlobalAlloc(GMEM_MOVEABLE, 1);
                if !hmark.is_null() {
                    let mptr = GlobalLock(hmark);
                    if !mptr.is_null() {
                        *mptr.cast::<u8>() = 1;
                        let _ = GlobalUnlock(hmark);
                        if SetClipboardData(fmt, hmark as HANDLE).is_null() {
                            let _ = GlobalFree(hmark);
                        }
                    } else {
                        let _ = GlobalFree(hmark);
                    }
                }
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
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
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        };
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

        let mut cpu_name = std::env::var("PROCESSOR_IDENTIFIER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Windows CPU".into());
        let subkey: Vec<u16> = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\0"
            .encode_utf16()
            .collect();
        let val_name: Vec<u16> = "ProcessorNameString\0".encode_utf16().collect();
        unsafe {
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
                let mut buf = [0u8; 512];
                let mut size = buf.len() as u32;
                let mut vtype = 0u32;
                if RegQueryValueExW(
                    hkey,
                    val_name.as_ptr(),
                    std::ptr::null(),
                    &mut vtype,
                    buf.as_mut_ptr(),
                    &mut size,
                ) == 0
                    && size >= 2
                {
                    let words: Vec<u16> = buf[..size as usize]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let name = String::from_utf16_lossy(&words)
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                    if !name.is_empty() {
                        cpu_name = name;
                    }
                }
                let _ = RegCloseKey(hkey);
            }
            let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
            ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            let mem_total = if GlobalMemoryStatusEx(&mut ms) != 0 {
                ms.ullTotalPhys
            } else {
                0
            };
            (cpu_name, mem_total)
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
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
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetSystemTimes;
        let to_u64 = |ft: FILETIME| ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        unsafe {
            let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                return 0.0;
            }
            let idle_u = to_u64(idle);
            // Kernel time includes idle time on Windows
            let total_u = to_u64(kernel).saturating_add(to_u64(user));
            let mut p = prev.lock().unwrap();
            let dt = total_u.saturating_sub(p.total);
            let di = idle_u.saturating_sub(p.idle);
            let had_prev = p.total > 0;
            p.total = total_u;
            p.idle = idle_u;
            if !had_prev || dt == 0 {
                0.0
            } else {
                (((dt.saturating_sub(di)) as f64 / dt as f64) * 1000.0)
                    .round()
                    .clamp(0.0, 1000.0)
                    / 10.0
            }
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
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
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        unsafe {
            let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
            ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut ms) == 0 || ms.ullTotalPhys == 0 {
                return 0.0;
            }
            let used = ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys);
            ((used as f64 / ms.ullTotalPhys as f64) * 1000.0).round() / 10.0
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        0.0
    }
}

fn sample_gpu(state: &Mutex<GpuProbeState>) -> (Option<f64>, Option<String>) {
    {
        let st = state.lock().unwrap();
        if st.disabled {
            return (None, None);
        }
    }
    let mut cmd = std::process::Command::new("nvidia-smi");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.args([
        "--query-gpu=name,utilization.gpu",
        "--format=csv,noheader,nounits",
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null());
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(first) = text.lines().next() {
                let mut parts = first.splitn(2, ',');
                let name = parts.next().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                let pct = parts
                    .next()
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .map(|v| v.clamp(0.0, 100.0));
                let mut st = state.lock().unwrap();
                if st.name.is_none() {
                    st.name = name.clone();
                }
                return (pct, st.name.clone().or(name));
            }
            (None, None)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            state.lock().unwrap().disabled = true;
            (None, None)
        }
        _ => {
            let st = state.lock().unwrap();
            (None, st.name.clone())
        }
    }
}
