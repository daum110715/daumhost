#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Size, WebviewWindow, WindowEvent};

const EXIT_CODE_RESTART: i32 = 42;
const EXIT_CODE_RESTART_ALL: i32 = 43;
const DEFAULT_WIDTH_DIP: f64 = 840.0;
const DEFAULT_HEIGHT_DIP: f64 = 940.0;
const WORKAREA_MARGIN_DIP: f64 = 32.0;
const TRAY_ID: &str = "main-tray";
const DEFAULT_TONES: [&str; 5] = ["6a4c9e", "1a8c57", "c47f17", "c43c4b", "8b8391"];
const CLIP_MAX: usize = 20 * 1024 * 1024;

static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
static DESKTOP_EXE_PATH: OnceLock<PathBuf> = OnceLock::new();
static GROUND_COLORREF: AtomicU32 = AtomicU32::new(0x00F3_F6F9);
static CLIP_SYNC_ON: AtomicBool = AtomicBool::new(false);
static SHUTTING_DOWN_GLOBAL: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize, Deserialize)]
struct SavedLook {
    dark: bool,
    ground: String,
    edge: String,
    tones: Vec<String>,
}

impl Default for SavedLook {
    fn default() -> Self {
        Self {
            dark: false,
            ground: "f9f6f3".into(),
            edge: "e6d9e7".into(),
            tones: DEFAULT_TONES.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedPlace {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    max: bool,
}

#[derive(Default)]
struct TrayRuntime {
    mode: String,
    up: bool,
    off: bool,
    rest: bool,
    last_mode: String,
    last_key: String,
    seen: bool,
    last_auto: Option<bool>,
    last_link: Option<bool>,
    look: SavedLook,
}

struct DaemonSupervisor {
    child: Arc<Mutex<Option<Child>>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    shutting_down: Arc<AtomicBool>,
    tray_rt: Arc<Mutex<TrayRuntime>>,
    #[cfg(windows)]
    job: Arc<Mutex<Option<usize>>>,
}

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(windows)]
fn parse_hex_colorref(hex: &str) -> Option<u32> {
    let (r, g, b) = parse_hex_rgb(hex)?;
    Some(((b as u32) << 16) | ((g as u32) << 8) | (r as u32))
}

fn icon_index_for_mode(mode: &str) -> usize {
    match mode {
        "busy" => 0,
        "idle" => 1,
        "connecting" | "retry" => 2,
        "auth" | "bad" => 3,
        _ => 4,
    }
}

/// 8x8 supersampled anti-aliased circle + white play mark matching `exe/build.mjs` / `exe/daumhost.c`.
fn render_state_icon(hex: &str) -> Image<'static> {
    let (br, bg, bb) = parse_hex_rgb(hex).unwrap_or((0x6a, 0x4c, 0x9e));
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let (cx, cy, r) = (16.0f32, 16.0f32, 14.5f32);
    let (ax, ay) = (12.2f32, 8.8f32);
    let (bx, by) = (23.2f32, 16.0f32);
    let (dx, dy) = (12.2f32, 23.2f32);
    let edge = |px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32| -> f32 {
        (px - x0) * (y1 - y0) - (py - y0) * (x1 - x0)
    };
    let tri_in = |px: f32, py: f32| -> bool {
        let e1 = edge(px, py, ax, ay, bx, by);
        let e2 = edge(px, py, bx, by, dx, dy);
        let e3 = edge(px, py, dx, dy, ax, ay);
        (e1 >= 0.0 && e2 >= 0.0 && e3 >= 0.0) || (e1 <= 0.0 && e2 <= 0.0 && e3 <= 0.0)
    };
    for y in 0..size {
        for x in 0..size {
            let mut alpha_sum = 0.0f32;
            let mut r_sum = 0.0f32;
            let mut g_sum = 0.0f32;
            let mut b_sum = 0.0f32;
            for sy in 0..8 {
                for sx in 0..8 {
                    let px = x as f32 + (sx as f32 + 0.5) / 8.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 8.0;
                    let dist2 = (px - cx) * (px - cx) + (py - cy) * (py - cy);
                    if dist2 <= r * r {
                        alpha_sum += 1.0;
                        if tri_in(px, py) {
                            r_sum += 255.0;
                            g_sum += 255.0;
                            b_sum += 255.0;
                        } else {
                            r_sum += br as f32;
                            g_sum += bg as f32;
                            b_sum += bb as f32;
                        }
                    }
                }
            }
            if alpha_sum > 0.0 {
                let idx = (y * size + x) * 4;
                rgba[idx] = (r_sum / alpha_sum).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (g_sum / alpha_sum).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (b_sum / alpha_sum).round().clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = ((alpha_sum / 64.0) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Image::new_owned(rgba, size as u32, size as u32)
}

fn update_tray_and_window_icon(app: &AppHandle, mode: &str, tones: &[String]) {
    let idx = icon_index_for_mode(mode);
    let hex = tones
        .get(idx)
        .map(|s| s.as_str())
        .unwrap_or(DEFAULT_TONES[idx]);
    let img = render_state_icon(hex);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(Some(img.clone()));
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_icon(img);
    }
}

fn daemon_ui_port() -> u16 {
    std::env::var("DAUMHOST_UI_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7799)
}

fn daemon_ui_url() -> String {
    format!("http://127.0.0.1:{}", daemon_ui_port())
}

fn daemon_http_request(method: &str, path: &str, content_type: Option<&str>, body: &[u8]) -> Option<Vec<u8>> {
    let port = daemon_ui_port();
    let mut stream = TcpStream::connect_timeout(
        &([127, 0, 0, 1], port).into(),
        Duration::from_millis(400),
    )
    .ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(3000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(3000)));
    let ct_hdr = match content_type {
        Some(ct) => format!("Content-Type: {ct}\r\n"),
        None => String::new(),
    };
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nx-daumhost: 1\r\n{ct_hdr}Content-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).ok()?;
    if !body.is_empty() {
        stream.write_all(body).ok()?;
    }
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).ok()?;
    if resp.len() < 12 || !resp.starts_with(b"HTTP/1.") {
        return None;
    }
    if &resp[9..12] != b"200" {
        return None;
    }
    let sep = resp.windows(4).position(|w| w == b"\r\n\r\n")?;
    Some(resp[sep + 4..].to_vec())
}

fn daemon_post(path: &str) -> bool {
    daemon_http_request("POST", path, None, &[]).is_some()
}

fn tray_post(path: &'static str, label: &'static str) {
    std::thread::spawn(move || {
        if !daemon_post(path) {
            show_balloon_notification(label, "后台没有确认这次操作，请打开 daumhost 查看状态后重试。", true);
        }
    });
}

fn show_main_window(app: &AppHandle) {
    let result = app.get_webview_window("main").map(|win| {
        win.show().and_then(|()| win.unminimize()).and_then(|()| win.set_focus())
    });
    if !matches!(result, Some(Ok(()))) {
        show_balloon_notification("无法打开 daumhost 窗口", "请从启动图标重新打开 daumhost。", true);
    }
}

fn daemon_is_listening(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(150)).is_ok()
}

fn wait_for_daemon(port: u16, attempts: usize) -> bool {
    for _ in 0..attempts {
        if daemon_is_listening(port) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn resolve_daemon_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("DAUMHOST_DAEMON_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.exists() {
            return p;
        }
    }
    let exe_name = if cfg!(windows) {
        "daumhostd.exe"
    } else {
        "daumhostd"
    };
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let candidates = [
                dir.join(exe_name),
                dir.join("resources").join(exe_name),
                dir.join("../lib/daumhost").join(exe_name),
            ];
            for c in candidates {
                if c.exists() {
                    return c;
                }
            }
        }
    }
    PathBuf::from(exe_name)
}

fn resolve_log_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("DAUMHOST_DATA_DIR") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit).join("daumhost.log");
        }
    }
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("daumhost").join("daumhost.log");
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".local/share/daumhost/daumhost.log");
        }
    }
    PathBuf::from(".tools/remote/daumhost.log")
}

#[cfg(windows)]
fn encode_ps_utf16(script: &str) -> String {
    use base64::Engine;
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(windows)]
fn run_ps_hidden(script: &str) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt;
    let encoded = encode_ps_utf16(script);
    Command::new("powershell.exe")
        .creation_flags(0x0800_0000)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .spawn()
}

fn open_local_target(target: &std::ffi::OsStr) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = target.encode_wide().chain(std::iter::once(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result <= 32 {
            return Err(format!("Windows 无法打开目标（错误 {result}）。"));
        }
    }
    #[cfg(not(windows))]
    {
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("无法打开目标：{e}"))?;
    }
    Ok(())
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
    open_local_target(std::ffi::OsStr::new(url))
}

fn open_log_file() -> Result<(), String> {
    let path = resolve_log_path();
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let result = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path);
        if let Err(err) = result {
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(err.to_string());
            }
        }
    }
    open_local_target(path.as_os_str())
}

#[cfg(windows)]
fn show_balloon_notification(title: &str, text: &str, is_error: bool) {
    let t = title.replace('\'', "''");
    let b = text.replace('\'', "''");
    let icon = if is_error { "Error" } else { "Info" };
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing\n\
         $n = New-Object System.Windows.Forms.NotifyIcon\n\
         $n.Icon = [System.Drawing.SystemIcons]::Application\n\
         $n.BalloonTipIcon = [System.Windows.Forms.ToolTipIcon]::{icon}\n\
         $n.BalloonTipTitle = '{t}'\n\
         $n.BalloonTipText = '{b}'\n\
         $n.Visible = $true\n\
         $n.ShowBalloonTip(6000)\n\
         Start-Sleep -Seconds 7\n\
         $n.Dispose()\n"
    );
    let _ = run_ps_hidden(&script);
}

#[cfg(not(windows))]
fn show_balloon_notification(_title: &str, _text: &str, _is_error: bool) {}

#[cfg(windows)]
fn reg_read_string(value_name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let subkey: Vec<u16> = "Software\\daumhost\0".encode_utf16().collect();
    let name: Vec<u16> = format!("{value_name}\0").encode_utf16().collect();
    let mut buf = [0u8; 4096];
    let mut size = buf.len() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 || size < 2 {
        return None;
    }
    let words: Vec<u16> = buf[..size as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(
        String::from_utf16_lossy(&words)
            .trim_end_matches('\0')
            .to_string(),
    )
}

#[cfg(windows)]
fn reg_write_string(value_name: &str, value: &str) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let subkey: Vec<u16> = "Software\\daumhost\0".encode_utf16().collect();
    let name: Vec<u16> = format!("{value_name}\0").encode_utf16().collect();
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            wide.as_ptr().cast(),
            (wide.len() * 2) as u32,
        );
    }
}

#[cfg(not(windows))]
fn reg_read_string(_value_name: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn reg_write_string(_value_name: &str, _value: &str) {}

fn load_saved_look() -> SavedLook {
    reg_read_string("look")
        .and_then(|s| serde_json::from_str::<SavedLook>(&s).ok())
        .unwrap_or_default()
}

fn save_window_place(win: &WebviewWindow) {
    let Ok(max) = win.is_maximized() else {
        return;
    };
    if max {
        if let Some(prev) = reg_read_string("place")
            .and_then(|s| serde_json::from_str::<SavedPlace>(&s).ok())
        {
            let next = SavedPlace { max: true, ..prev };
            if let Ok(json) = serde_json::to_string(&next) {
                reg_write_string("place", &json);
            }
            return;
        }
    }
    if let (Ok(pos), Ok(sz)) = (win.outer_position(), win.outer_size()) {
        if sz.width >= 300 && sz.height >= 300 {
            let place = SavedPlace {
                x: pos.x,
                y: pos.y,
                w: sz.width,
                h: sz.height,
                max,
            };
            if let Ok(json) = serde_json::to_string(&place) {
                reg_write_string("place", &json);
            }
        }
    }
}

fn restore_window_place(win: &WebviewWindow) -> bool {
    let Some(place) = reg_read_string("place")
        .and_then(|s| serde_json::from_str::<SavedPlace>(&s).ok())
    else {
        return false;
    };
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
        let rc = RECT {
            left: place.x,
            top: place.y,
            right: place.x + place.w as i32,
            bottom: place.y + place.h as i32,
        };
        if unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONULL).is_null() } {
            return false;
        }
    }
    let _ = win.set_size(Size::Physical(PhysicalSize {
        width: place.w,
        height: place.h,
    }));
    let _ = win.set_position(Position::Physical(PhysicalPosition {
        x: place.x,
        y: place.y,
    }));
    if place.max {
        let _ = win.maximize();
    }
    true
}

#[cfg(windows)]
fn sync_autostart_registry(on: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = "daumhost\0".encode_utf16().collect();
    let value = if on {
        let exe = canonical_desktop_exe().ok_or("找不到 daumhost 启动程序。")?;
        Some(format!("\"{}\" /quiet\0", exe.display()).encode_utf16().collect::<Vec<_>>())
    } else {
        None
    };
    let rc = unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let opened = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey);
        if opened != 0 {
            opened
        } else {
            let updated = if let Some(value) = value.as_ref() {
                RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    value.as_ptr().cast(),
                    (value.len() * 2) as u32,
                )
            } else {
                RegDeleteValueW(hkey, name.as_ptr())
            };
            let _ = RegCloseKey(hkey);
            updated
        }
    };
    if rc == 0 || (!on && rc == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(rc as i32).to_string())
    }
}

#[cfg(not(windows))]
fn sync_autostart_registry(_on: bool) -> Result<(), String> { Ok(()) }

#[cfg(windows)]
fn sync_shortcuts(on: bool) -> Result<(), String> {
    let exe = canonical_desktop_exe().ok_or("找不到 daumhost 启动程序。")?;
    let dir = exe
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let exe_esc = exe.display().to_string().replace('\'', "''");
    let dir_esc = dir.replace('\'', "''");
    let script = if on {
        format!(
            "$ws = New-Object -ComObject WScript.Shell\n\
             foreach ($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {{\n\
               $l = $ws.CreateShortcut((Join-Path $d 'daumhost.lnk'))\n\
               $l.TargetPath = '{exe_esc}'\n\
               $l.WorkingDirectory = '{dir_esc}'\n\
               $l.IconLocation = '{exe_esc},0'\n\
               $l.Description = 'daumhost'\n\
               $l.Save()\n\
             }}"
        )
    } else {
        "foreach ($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {\n\
           $p = Join-Path $d 'daumhost.lnk'\n\
           if (Test-Path $p) { Remove-Item $p -Force }\n\
         }".to_string()
    };
    let mut child = run_ps_hidden(&format!("$ErrorActionPreference = 'Stop'\n{script}"))
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || match child.wait() {
        Ok(status) if status.success() => {}
        Ok(status) => show_balloon_notification("快捷方式设置未生效", &status.to_string(), true),
        Err(err) => show_balloon_notification("快捷方式设置未生效", &err.to_string(), true),
    });
    Ok(())
}

#[cfg(not(windows))]
fn sync_shortcuts(_on: bool) -> Result<(), String> { Ok(()) }

#[cfg(windows)]
fn ensure_single_instance(quiet: bool) -> Option<usize> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, SetForegroundWindow,
        ShowWindow, SW_RESTORE,
    };
    let name: Vec<u16> = "Local\\daumhost-tray\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !quiet {
            let title: Vec<u16> = "daumhost\0".encode_utf16().collect();
            let existing = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
            if !existing.is_null() {
                let mut pid = 0u32;
                unsafe {
                    GetWindowThreadProcessId(existing, &mut pid);
                    AllowSetForegroundWindow(pid);
                    ShowWindow(existing, SW_RESTORE);
                    SetForegroundWindow(existing);
                }
            }
        }
        return None;
    }
    Some(handle as usize)
}

#[cfg(windows)]
fn create_kill_on_close_job() -> Option<usize> {
    use windows_sys::Win32::System::JobObjects::{
        CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        Some(job as usize)
    }
}

#[cfg(windows)]
fn assign_child_to_job(job: usize, child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    unsafe {
        let _ = AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE);
    }
}

#[cfg(windows)]
unsafe extern "system" fn frame_subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    id: usize,
    ref_data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetSystemMetrics, GetWindowRect, IsZoomed, NCCALCSIZE_PARAMS, HTBOTTOM,
        HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SM_CXFRAME,
        SM_CXPADDEDBORDER, SM_CYFRAME, WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_NCCALCSIZE,
        WM_NCHITTEST,
    };

    let _ = (id, ref_data);
    if msg == WM_NCCALCSIZE && wparam != 0 {
        let p = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
        let top = p.rgrc[0].top;
        let ret = DefSubclassProc(hwnd, msg, wparam, lparam);
        let pad = if IsZoomed(hwnd) != 0 {
            GetSystemMetrics(SM_CYFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER)
        } else {
            0
        };
        p.rgrc[0].top = top + pad;
        return ret;
    }
    if msg == WM_NCHITTEST && IsZoomed(hwnd) == 0 {
        let hit = DefSubclassProc(hwnd, msg, wparam, lparam);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rect) != 0 {
            let x = (lparam & 0xffff) as i16 as i32;
            let y = ((lparam >> 16) & 0xffff) as i16 as i32;
            let bx = (GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER)).max(6);
            let by = (GetSystemMetrics(SM_CYFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER)).max(6);
            let left = x < rect.left + bx;
            let right = x >= rect.right - bx;
            let top = y < rect.top + by;
            let bottom = y >= rect.bottom - by;
            if top && left {
                return HTTOPLEFT as isize;
            }
            if top && right {
                return HTTOPRIGHT as isize;
            }
            if bottom && left {
                return HTBOTTOMLEFT as isize;
            }
            if bottom && right {
                return HTBOTTOMRIGHT as isize;
            }
            if top {
                return HTTOP as isize;
            }
            if bottom {
                return HTBOTTOM as isize;
            }
            if left {
                return HTLEFT as isize;
            }
            if right {
                return HTRIGHT as isize;
            }
        }
        return hit;
    }
    if msg == WM_ERASEBKGND {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetClientRect(hwnd, &mut rc);
        let brush = CreateSolidBrush(GROUND_COLORREF.load(Ordering::Relaxed));
        FillRect(wparam as HDC, &rc, brush);
        DeleteObject(brush);
        return 1;
    }
    if msg == WM_ACTIVATE {
        let active = (wparam & 0xffff) != WA_INACTIVE as usize;
        if let Some(handle) = APP_HANDLE.get() {
            let _ = handle.emit("active", active);
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(windows)]
fn install_native_frameless_subclass(win: &WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, SetWindowPos, MSGFLT_ALLOW, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WM_COMMAND,
    };

    if let Ok(hwnd) = win.hwnd() {
        let hwnd = hwnd.0 as HWND;
        unsafe {
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_COMMAND, MSGFLT_ALLOW, std::ptr::null_mut());
            let _ = SetWindowSubclass(hwnd, Some(frame_subclass_proc), 0xD404, 0);
            let _ = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(not(windows))]
fn install_native_frameless_subclass(_win: &WebviewWindow) {}

#[cfg(windows)]
fn apply_dwm_frame_specs(win: &WebviewWindow, dark: bool, ground_hex: &str, edge_hex: &str) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;

    if let Some(g) = parse_hex_colorref(ground_hex) {
        GROUND_COLORREF.store(g, Ordering::Relaxed);
    }
    if let Ok(hwnd) = win.hwnd() {
        let hwnd = hwnd.0 as HWND;
        unsafe {
            let round: i32 = 2;
            let _ = DwmSetWindowAttribute(
                hwnd,
                33,
                (&round as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let dark_val: i32 = if dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                20,
                (&dark_val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            if let Some(colorref) = parse_hex_colorref(edge_hex) {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    34,
                    (&colorref as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
            let _ = InvalidateRect(hwnd, std::ptr::null(), 1);
        }
    }
}

#[cfg(not(windows))]
fn apply_dwm_frame_specs(_win: &WebviewWindow, _dark: bool, _ground_hex: &str, _edge_hex: &str) {}

#[cfg(windows)]
fn start_clipboard_listener_thread() {
    std::thread::spawn(|| {
        use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::System::DataExchange::{
            AddClipboardFormatListener, CloseClipboard, GetClipboardData,
            IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
        };
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, RegisterClassW, TranslateMessage,
            HWND_MESSAGE, MSG, WNDCLASSW,
        };

        const WM_CLIPBOARDUPDATE: u32 = 0x031D;
        const CF_UNICODETEXT: u32 = 13;

        unsafe fn has_fmt(name: &str) -> bool {
            let w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
            let id = RegisterClipboardFormatW(w.as_ptr());
            id != 0 && IsClipboardFormatAvailable(id) != 0
        }

        unsafe fn fmt_says_no(name: &str) -> bool {
            let w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
            let id = RegisterClipboardFormatW(w.as_ptr());
            if id == 0 || IsClipboardFormatAvailable(id) == 0 {
                return false;
            }
            let h: HANDLE = GetClipboardData(id);
            if h.is_null() || GlobalSize(h) < 4 {
                return false;
            }
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return false;
            }
            let val = *(ptr as *const u32);
            let _ = GlobalUnlock(h);
            val == 0
        }

        unsafe fn on_clipboard_changed(owner: HWND) {
            if !CLIP_SYNC_ON.load(Ordering::Relaxed) || SHUTTING_DOWN_GLOBAL.load(Ordering::Relaxed) {
                return;
            }
            let mut opened = false;
            for _ in 0..20 {
                if OpenClipboard(owner) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if !opened {
                return;
            }
            let payload: Option<(&'static str, Vec<u8>)> = (|| {
                if has_fmt("DaumHost.Clip")
                    || has_fmt("ExcludeClipboardContentFromMonitorProcessing")
                    || has_fmt("Clipboard Viewer Ignore")
                    || fmt_says_no("CanIncludeInClipboardHistory")
                    || fmt_says_no("CanUploadToCloudClipboard")
                {
                    return None;
                }
                let png_w: Vec<u16> = "PNG\0".encode_utf16().collect();
                let png_fmt = RegisterClipboardFormatW(png_w.as_ptr());
                if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
                    let h = GetClipboardData(CF_UNICODETEXT);
                    if !h.is_null() {
                        let sz = GlobalSize(h);
                        let ptr = GlobalLock(h);
                        if !ptr.is_null() && sz >= 2 {
                            let words = std::slice::from_raw_parts(ptr as *const u16, sz / 2);
                            let len = words.iter().position(|&c| c == 0).unwrap_or(words.len());
                            let text = String::from_utf16_lossy(&words[..len]);
                            let _ = GlobalUnlock(h);
                            let bytes = text.into_bytes();
                            if !bytes.is_empty() && bytes.len() <= CLIP_MAX {
                                return Some(("text/plain; charset=utf-8", bytes));
                            }
                        } else if !ptr.is_null() {
                            let _ = GlobalUnlock(h);
                        }
                    }
                } else if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt) != 0 {
                    let h = GetClipboardData(png_fmt);
                    if !h.is_null() {
                        let sz = GlobalSize(h);
                        let ptr = GlobalLock(h);
                        if !ptr.is_null() && sz > 0 && sz <= CLIP_MAX {
                            let data = std::slice::from_raw_parts(ptr as *const u8, sz).to_vec();
                            let _ = GlobalUnlock(h);
                            return Some(("image/png", data));
                        } else if !ptr.is_null() {
                            let _ = GlobalUnlock(h);
                        }
                    }
                }
                None
            })();
            let _ = CloseClipboard();
            if let Some((ct, bytes)) = payload {
                let _ = daemon_http_request("POST", "/clip", Some(ct), &bytes);
            }
        }

        unsafe extern "system" fn clip_proc(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
        ) -> LRESULT {
            if msg == WM_CLIPBOARDUPDATE {
                on_clipboard_changed(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }

        unsafe {
            let class_name: Vec<u16> = "DaumHostClipWatcher\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(clip_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            let _ = AddClipboardFormatListener(hwnd);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW_compat(&mut msg) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

#[cfg(windows)]
unsafe fn GetMessageW_compat(msg: *mut windows_sys::Win32::UI::WindowsAndMessaging::MSG) -> i32 {
    windows_sys::Win32::UI::WindowsAndMessaging::GetMessageW(msg, std::ptr::null_mut(), 0, 0)
}

#[cfg(not(windows))]
fn start_clipboard_listener_thread() {}

fn clamp_initial_height(win: &WebviewWindow) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
        if let Ok(scale) = win.scale_factor() {
            if scale > 0.0 {
                let mut work = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) } != 0 {
                    let max_h = ((work.bottom - work.top) as f64 / scale) - WORKAREA_MARGIN_DIP;
                    if max_h > 560.0 && DEFAULT_HEIGHT_DIP > max_h {
                        let _ = win.set_size(Size::Logical(LogicalSize {
                            width: DEFAULT_WIDTH_DIP,
                            height: max_h,
                        }));
                        let _ = win.center();
                    }
                    return;
                }
            }
        }
    }
    if let Ok(Some(monitor)) = win.current_monitor() {
        let scale = monitor.scale_factor();
        if scale > 0.0 {
            let max_h = (monitor.size().height as f64 / scale) - WORKAREA_MARGIN_DIP;
            if max_h > 560.0 && DEFAULT_HEIGHT_DIP > max_h {
                let _ = win.set_size(Size::Logical(LogicalSize {
                    width: DEFAULT_WIDTH_DIP,
                    height: max_h,
                }));
                let _ = win.center();
            }
        }
    }
}

fn canonical_desktop_exe() -> Option<PathBuf> {
    if let Some(p) = DESKTOP_EXE_PATH.get() {
        return Some(p.clone());
    }
    std::env::current_exe().ok()
}

fn spawn_daemon_process(port: u16, #[cfg(windows)] job: Option<usize>) -> Option<Child> {
    let bin = resolve_daemon_binary();
    let mut cmd = Command::new(&bin);
    cmd.env("DAUMHOST_SUPERVISED", "1");
    // Report the running desktop binary's own version, rather than assuming it matches daumhostd.
    cmd.env("DAUMHOST_DESKTOP_VERSION", env!("CARGO_PKG_VERSION"));
    if let Some(cur_exe) = canonical_desktop_exe() {
        cmd.env("DAUMHOST_DESKTOP_EXE", cur_exe);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd.spawn().ok()?;
    #[cfg(windows)]
    if let Some(j) = job {
        assign_child_to_job(j, &child);
    }
    wait_for_daemon(port, 80);
    Some(child)
}

fn relaunch_self(app: &AppHandle, show_window: bool) {
    if SHUTTING_DOWN_GLOBAL.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(cur_exe) = canonical_desktop_exe() {
        let mut cmd = Command::new(&cur_exe);
        cmd.arg("--asked")
            .arg("--after")
            .arg(std::process::id().to_string());
        if !show_window {
            cmd.arg("/quiet");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let _ = cmd.spawn();
    }
    SHUTTING_DOWN_GLOBAL.store(false, Ordering::SeqCst);
    graceful_quit(app);
}

fn graceful_quit(app: &AppHandle) {
    SHUTTING_DOWN_GLOBAL.store(true, Ordering::SeqCst);
    if let Some(state) = app.try_state::<DaemonSupervisor>() {
        state.shutting_down.store(true, Ordering::SeqCst);
        daemon_post("/quit");
        let child_opt = state.child.lock().ok().and_then(|mut g| g.take());
        if let Some(mut c) = child_opt {
            let deadline = Instant::now() + Duration::from_millis(2000);
            while Instant::now() < deadline {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = c.kill();
        }
        #[cfg(windows)]
        if let Ok(mut jg) = state.job.lock() {
            if let Some(j) = jg.take() {
                unsafe {
                    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
                    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
                    let _ = TerminateJobObject(j as HANDLE, 0);
                    let _ = CloseHandle(j as HANDLE);
                }
            }
        }
    }
    if let Some(win) = app.get_webview_window("main") {
        save_window_place(&win);
    }
    app.exit(0);
}

#[tauri::command]
fn apply_window_look(
    app: AppHandle,
    window: WebviewWindow,
    dark: bool,
    ground: String,
    edge: String,
    tones: Option<Vec<String>>,
) {
    apply_dwm_frame_specs(&window, dark, &ground, &edge);
    if let Some(state) = app.try_state::<DaemonSupervisor>() {
        let (mode, saved_tones) = {
            let mut rt = state.tray_rt.lock().unwrap();
            rt.look.dark = dark;
            rt.look.ground = ground;
            rt.look.edge = edge;
            if let Some(t) = tones {
                if t.len() == 5 {
                    rt.look.tones = t;
                }
            }
            if let Ok(json) = serde_json::to_string(&rt.look) {
                reg_write_string("look", &json);
            }
            (
                if rt.mode.is_empty() { "off".into() } else { rt.mode.clone() },
                rt.look.tones.clone(),
            )
        };
        update_tray_and_window_icon(&app, &mode, &saved_tones);
    }
}

#[tauri::command]
fn open_browser() -> Result<(), String> {
    open_url_in_browser(&daemon_ui_url())
}

#[tauri::command]
fn open_log() -> Result<(), String> {
    open_log_file()
}

#[tauri::command]
fn elevate_restart(app: AppHandle, window: WebviewWindow) -> String {
    // Only this desktop's own loopback page may request the fixed UAC relaunch.
    let allowed_view = window.label() == "main" && window.url().ok().is_some_and(|url| {
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port_or_known_default() == Some(daemon_ui_port())
            && url.path() == "/"
            && url.username().is_empty()
            && url.password().is_none()
    });
    let Some(state) = app.try_state::<DaemonSupervisor>() else {
        return "unavailable".into();
    };
    if !allowed_view || !state.child.lock().unwrap().as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    {
        return "unavailable".into();
    }
    {
        let tray = state.tray_rt.lock().unwrap();
        if !tray.up {
            return "unavailable".into();
        }
        if tray.mode == "busy" {
            return "busy".into();
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let Some(exe) = canonical_desktop_exe() else {
            return "error:1".into();
        };
        let verb: Vec<u16> = "runas\0".encode_utf16().collect();
        let file: Vec<u16> = format!("{}\0", exe.display()).encode_utf16().collect();
        let params: Vec<u16> = format!("--asked --after {}\0", std::process::id())
            .encode_utf16()
            .collect();
        let parent = window.hwnd().map(|h| h.0 as HWND).unwrap_or(std::ptr::null_mut());
        let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOASYNC;
        sei.hwnd = parent;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        let ok = unsafe { ShellExecuteExW(&mut sei) };
        if ok != 0 {
            let h = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                graceful_quit(&h);
            });
            "ok".into()
        } else {
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if err == 1223 {
                "cancelled".into()
            } else {
                format!("error:{err}")
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, window);
        "error:unsupported".into()
    }
}

fn confirm_quit_if_busy(app: &AppHandle) -> bool {
    let busy = app
        .try_state::<DaemonSupervisor>()
        .map(|s| s.tray_rt.lock().unwrap().mode == "busy")
        .unwrap_or(false);
    if !busy {
        return true;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, IDOK, MB_ICONWARNING, MB_OKCANCEL,
        };
        let text: Vec<u16> = "有任务正在运行。现在退出将中止该任务。\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "daumhost\0".encode_utf16().collect();
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OKCANCEL | MB_ICONWARNING) == IDOK }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn main() {
    // Capture the original exe path before daumhostd can rename it to `.old-<ts>` during an in-place update.
    if let Ok(exe) = std::env::current_exe() {
        let _ = DESKTOP_EXE_PATH.set(exe);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "/quiet");

    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--after") {
        if let Some(pid_s) = args.get(pos + 1) {
            if let Ok(pid) = pid_s.parse::<u32>() {
                unsafe {
                    use windows_sys::Win32::Foundation::CloseHandle;
                    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
                    const SYNCHRONIZE: u32 = 0x0010_0000;
                    let old = OpenProcess(SYNCHRONIZE, 0, pid);
                    if !old.is_null() {
                        WaitForSingleObject(old, 10_000);
                        CloseHandle(old);
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    let _mutex_guard = match ensure_single_instance(quiet) {
        Some(h) => h,
        None => return,
    };

    #[cfg(windows)]
    let job_handle = create_kill_on_close_job();
    let port = daemon_ui_port();
    let initial_child = if daemon_is_listening(port) {
        None
    } else {
        #[cfg(windows)]
        {
            spawn_daemon_process(port, job_handle)
        }
        #[cfg(not(windows))]
        {
            spawn_daemon_process(port)
        }
    };
    let initial_started = initial_child.as_ref().map(|_| Instant::now());

    let child_arc = Arc::new(Mutex::new(initial_child));
    let started_arc = Arc::new(Mutex::new(initial_started));
    let shutting_down = Arc::new(AtomicBool::new(false));
    let saved_look = load_saved_look();
    #[cfg(windows)]
    if let Some(g) = parse_hex_colorref(&saved_look.ground) {
        GROUND_COLORREF.store(g, Ordering::Relaxed);
    }
    let tray_rt = Arc::new(Mutex::new(TrayRuntime {
        mode: "off".into(),
        look: saved_look.clone(),
        ..Default::default()
    }));
    let ui_url = daemon_ui_url();

    let sup_child = child_arc.clone();
    let sup_started = started_arc.clone();
    let sup_stop = shutting_down.clone();
    let sup_tray_rt = tray_rt.clone();
    #[cfg(windows)]
    let sup_job = Arc::new(Mutex::new(job_handle));
    #[cfg(windows)]
    let sup_job_worker = sup_job.clone();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            apply_window_look,
            open_browser,
            open_log,
            elevate_restart
        ])
        .manage(DaemonSupervisor {
            child: child_arc,
            started_at: started_arc,
            shutting_down,
            tray_rt,
            #[cfg(windows)]
            job: sup_job,
        })
        .setup(move |app| {
            let _ = APP_HANDLE.set(app.handle().clone());

            let open_item = MenuItem::with_id(app, "open", "打开 daumhost", true, None::<&str>)?;
            let toggle_item = MenuItem::with_id(app, "toggle", "暂停接收任务", false, None::<&str>)?;
            let reconnect_item = MenuItem::with_id(app, "reconnect", "重新连接", false, None::<&str>)?;
            let screen_item = MenuItem::with_id(app, "screen", "关闭屏幕", true, None::<&str>)?;
            let rest_item = CheckMenuItem::with_id(app, "rest", "半小时没任务后自动睡眠", false, false, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let browser_item = MenuItem::with_id(app, "browser", "在浏览器中打开", false, None::<&str>)?;
            let log_item = MenuItem::with_id(app, "log", "查看日志", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出 daumhost", true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[
                    &open_item,
                    &toggle_item,
                    &reconnect_item,
                    &screen_item,
                    &rest_item,
                    &sep,
                    &browser_item,
                    &log_item,
                    &quit_item,
                ],
            )?;

            let init_icon = render_state_icon(
                saved_look
                    .tones
                    .get(4)
                    .map(|s| s.as_str())
                    .unwrap_or(DEFAULT_TONES[4]),
            );

            let tray = TrayIconBuilder::with_id(TRAY_ID)
                .icon(init_icon.clone())
                .tooltip("daumhost · 正在启动")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main_window(app),
                    "toggle" => {
                        let off = app
                            .try_state::<DaemonSupervisor>()
                            .map(|s| s.tray_rt.lock().unwrap().off)
                            .unwrap_or(false);
                        tray_post(if off { "/resume" } else { "/pause" }, "无法切换任务接收状态");
                    }
                    "reconnect" => {
                        tray_post("/reconnect", "无法重新连接");
                    }
                    "rest" => {
                        let rest = app
                            .try_state::<DaemonSupervisor>()
                            .map(|s| s.tray_rt.lock().unwrap().rest)
                            .unwrap_or(false);
                        tray_post(if rest { "/rest-off" } else { "/rest-on" }, "无法更改自动休眠设置");
                    }
                    "screen" => {
                        #[cfg(windows)]
                        std::thread::spawn(|| {
                            std::thread::sleep(Duration::from_secs(1));
                            use windows_sys::Win32::Foundation::HWND;
                            use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
                            if unsafe { PostMessageW(0xffffusize as HWND, 0x0112, 0xF170, 2) } == 0 {
                                show_balloon_notification("关闭屏幕失败", "Windows 未接受关闭屏幕的请求。", true);
                            }
                        });
                    }
                    "browser" => {
                        if let Err(err) = open_url_in_browser(&daemon_ui_url()) {
                            show_balloon_notification("无法打开浏览器", &err, true);
                        }
                    }
                    "log" => {
                        if let Err(err) = open_log_file() {
                            show_balloon_notification("无法打开日志", &err, true);
                        }
                    }
                    "quit" => {
                        if confirm_quit_if_busy(app) {
                            graceful_quit(app);
                        }
                    }
                    _ => {}
                })
                .build(app)?;
            let _ = tray;

            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_icon(init_icon);
                if !restore_window_place(&win) {
                    clamp_initial_height(&win);
                }
                #[cfg(not(windows))]
                let _ = win.set_decorations(false);
                install_native_frameless_subclass(&win);
                apply_dwm_frame_specs(&win, saved_look.dark, &saved_look.ground, &saved_look.edge);
                if let Ok(parsed) = ui_url.parse() {
                    let _ = win.navigate(parsed);
                }
                if quiet {
                    let _ = win.hide();
                }
            }

            start_clipboard_listener_thread();

            // Combined daemon supervisor + /tray poller (2s healthy poll, fast restart on exit 42 or crash w/ 3-strike backoff)
            let handle = app.handle().clone();
            let reload_url = ui_url.clone();
            let toggle_h = toggle_item.clone();
            let reconnect_h = reconnect_item.clone();
            let rest_h = rest_item.clone();
            let browser_h = browser_item.clone();

            std::thread::spawn(move || {
                let port = daemon_ui_port();
                let mut fails: u32 = 0;
                let mut gave_up = false;

                loop {
                    if sup_stop.load(Ordering::SeqCst) {
                        break;
                    }

                    // Poll /tray
                    if let Some(raw) = daemon_http_request("GET", "/tray", None, &[]) {
                        fails = 0;
                        gave_up = false;
                        let text = String::from_utf8_lossy(&raw);
                        let lines: Vec<&str> = text.split('\n').collect();
                        if lines.len() >= 8 {
                            let mode = lines[0].trim().to_string();
                            let tip = lines[1].trim().to_string();
                            let pause_label = lines[2].trim().to_string();
                            let tell_key = lines[3].trim().to_string();
                            let tell_title = lines[4].trim().to_string();
                            let tell_text = lines[5].trim().to_string();
                            let autostart = lines[6].trim() == "1";
                            let shortcut = lines[7].trim() == "1";
                            let tray_again = lines.get(8).map(|s| s.trim() == "1").unwrap_or(false);
                            let clip_on = lines.get(9).map(|s| s.trim() == "1").unwrap_or(false);
                            let rest_on = lines.get(10).map(|s| s.trim() == "1").unwrap_or(false);
                            let off = lines.get(11).map(|s| s.trim() == "1")
                                .unwrap_or_else(|| pause_label == "恢复接收任务");
                            let can_reconnect = lines.get(12).map(|s| s.trim() == "1").unwrap_or(!off);

                            if tray_again && mode != "busy" {
                                let visible = handle
                                    .get_webview_window("main")
                                    .and_then(|w| w.is_visible().ok())
                                    .unwrap_or(false);
                                if !visible {
                                    relaunch_self(&handle, false);
                                    break;
                                }
                            }

                            CLIP_SYNC_ON.store(clip_on, Ordering::Relaxed);

                            let (need_icon, tones, notify_auth, notify_tell, sync_auto, sync_link) = {
                                let mut rt = sup_tray_rt.lock().unwrap();
                                let mode_changed = rt.mode != mode;
                                let notify_auth = mode == "auth" && rt.last_mode != "auth";
                                rt.mode = mode.clone();
                                rt.last_mode = mode.clone();
                                rt.up = true;
                                rt.off = off;
                                rt.rest = rest_on;
                                let notify_tell = if !rt.seen {
                                    rt.seen = true;
                                    rt.last_key = tell_key;
                                    None
                                } else if !tell_key.is_empty() && tell_key != rt.last_key {
                                    rt.last_key = tell_key;
                                    Some((tell_title, tell_text))
                                } else {
                                    None
                                };
                                let sync_auto = if rt.last_auto != Some(autostart) {
                                    rt.last_auto = Some(autostart);
                                    Some(autostart)
                                } else {
                                    None
                                };
                                let sync_link = if rt.last_link != Some(shortcut) {
                                    rt.last_link = Some(shortcut);
                                    Some(shortcut)
                                } else {
                                    None
                                };
                                (
                                    mode_changed,
                                    rt.look.tones.clone(),
                                    notify_auth,
                                    notify_tell,
                                    sync_auto,
                                    sync_link,
                                )
                            };

                            if need_icon {
                                update_tray_and_window_icon(&handle, &mode, &tones);
                            }
                            if let Some(tray) = handle.tray_by_id(TRAY_ID) {
                                let _ = tray.set_tooltip(Some(&tip));
                            }
                            let _ = toggle_h.set_text(&pause_label);
                            let _ = toggle_h.set_enabled(true);
                            let _ = reconnect_h.set_enabled(can_reconnect);
                            let _ = rest_h.set_enabled(true);
                            let _ = rest_h.set_checked(rest_on);
                            let _ = browser_h.set_enabled(true);

                            if let Some(on) = sync_auto {
                                if let Err(err) = sync_autostart_registry(on) {
                                    show_balloon_notification("登录自动启动设置未生效", &err, true);
                                }
                            }
                            if let Some(on) = sync_link {
                                if let Err(err) = sync_shortcuts(on) {
                                    show_balloon_notification("快捷方式设置未生效", &err, true);
                                }
                            }
                            if notify_auth {
                                show_balloon_notification(
                                    "无法登录服务器",
                                    "自动连接须使用无需密码的密钥登录。请打开 daumhost 查看详情。",
                                    true,
                                );
                            } else if let Some((title, body)) = notify_tell {
                                show_balloon_notification(&title, &body, title != "任务已完成");
                            }
                        }
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }

                    // Daemon not answering: update UI menu disabled state
                    {
                        let mut rt = sup_tray_rt.lock().unwrap();
                        rt.up = false;
                    }
                    let _ = toggle_h.set_enabled(false);
                    let _ = reconnect_h.set_enabled(false);
                    let _ = rest_h.set_enabled(false);
                    let _ = browser_h.set_enabled(false);

                    // Inspect child process state
                    let action = {
                        let mut guard = match sup_child.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        match guard.as_mut() {
                            Some(child) => match child.try_wait() {
                                Ok(Some(status)) => {
                                    *guard = None;
                                    let ran_ms = sup_started
                                        .lock()
                                        .unwrap()
                                        .map(|t| t.elapsed())
                                        .unwrap_or(Duration::ZERO);
                                    if status.code() == Some(EXIT_CODE_RESTART_ALL) {
                                        fails = 0;
                                        "restart_all"
                                    } else if status.code() == Some(EXIT_CODE_RESTART) {
                                        fails = 0;
                                        "restart_reload"
                                    } else {
                                        if ran_ms < Duration::from_secs(20) {
                                            fails += 1;
                                        } else {
                                            fails = 0;
                                        }
                                        "restart"
                                    }
                                }
                                Ok(None) => "still_starting",
                                Err(_) => "still_starting",
                            },
                            None => "restart",
                        }
                    };

                    if action == "restart_all" {
                        let visible = handle
                            .get_webview_window("main")
                            .and_then(|w| w.is_visible().ok())
                            .unwrap_or(true);
                        relaunch_self(&handle, visible);
                        break;
                    }

                    if action == "still_starting" {
                        if let Some(tray) = handle.tray_by_id(TRAY_ID) {
                            let _ = tray.set_tooltip(Some("daumhost · 正在启动"));
                        }
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }

                    if fails >= 3 {
                        if !gave_up {
                            gave_up = true;
                            show_balloon_notification(
                                "daumhost 无法启动",
                                "daumhost 连续多次启动后立即退出，请右键托盘查看日志。",
                                true,
                            );
                        }
                        let tones = sup_tray_rt.lock().unwrap().look.tones.clone();
                        update_tray_and_window_icon(&handle, "bad", &tones);
                        if let Some(tray) = handle.tray_by_id(TRAY_ID) {
                            let _ = tray.set_tooltip(Some("daumhost · 无法启动，请右键查看日志"));
                        }
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }

                    if !sup_stop.load(Ordering::SeqCst) {
                        let spawned = {
                            #[cfg(windows)]
                            {
                                let j = *sup_job_worker.lock().unwrap();
                                spawn_daemon_process(port, j)
                            }
                            #[cfg(not(windows))]
                            {
                                spawn_daemon_process(port)
                            }
                        };
                        if let Some(new_child) = spawned {
                            *sup_child.lock().unwrap() = Some(new_child);
                            *sup_started.lock().unwrap() = Some(Instant::now());
                            if action == "restart_reload" {
                                if let Some(win) = handle.get_webview_window("main") {
                                    if let Ok(parsed) = reload_url.parse() {
                                        let _ = win.navigate(parsed);
                                    }
                                }
                            }
                        } else {
                            fails += 1;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(800));
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if let Some(wv) = window.app_handle().get_webview_window("main") {
                    save_window_place(&wv);
                }
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to run Daumhost desktop application");
}
