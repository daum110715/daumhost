#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{LogicalSize, Manager, Size, WebviewWindow, WindowEvent};

const EXIT_CODE_RESTART: i32 = 42;
const DEFAULT_WIDTH_DIP: f64 = 840.0;
const DEFAULT_HEIGHT_DIP: f64 = 940.0;
const WORKAREA_MARGIN_DIP: f64 = 32.0;

struct DaemonSupervisor {
    child: Arc<Mutex<Option<Child>>>,
    shutting_down: Arc<AtomicBool>,
}

#[cfg(windows)]
fn parse_hex_colorref(hex: &str) -> Option<u32> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u32::from_str_radix(&s[0..2], 16).ok()?;
    let g = u32::from_str_radix(&s[2..4], 16).ok()?;
    let b = u32::from_str_radix(&s[4..6], 16).ok()?;
    // Windows COLORREF is 0x00BBGGRR
    Some((b << 16) | (g << 8) | r)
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
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, GetWindowRect, IsZoomed, NCCALCSIZE_PARAMS, HTBOTTOM, HTBOTTOMLEFT,
        HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SM_CXFRAME,
        SM_CXPADDEDBORDER, SM_CYFRAME, WM_NCCALCSIZE, WM_NCHITTEST,
    };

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
        let _ = (id, ref_data);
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
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(windows)]
fn install_native_frameless_subclass(win: &WebviewWindow) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };

    if let Ok(hwnd) = win.hwnd() {
        let hwnd = hwnd.0 as HWND;
        unsafe {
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
fn apply_dwm_frame_specs(win: &WebviewWindow, dark: bool, edge_hex: &str) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    if let Ok(hwnd) = win.hwnd() {
        let hwnd = hwnd.0 as HWND;
        unsafe {
            // DWMWA_WINDOW_CORNER_PREFERENCE (33) = DWMWCP_ROUND (2)
            let round: i32 = 2;
            let _ = DwmSetWindowAttribute(
                hwnd,
                33,
                (&round as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            // DWMWA_USE_IMMERSIVE_DARK_MODE (20)
            let dark_val: i32 = if dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                20,
                (&dark_val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            // DWMWA_BORDER_COLOR (34)
            if let Some(colorref) = parse_hex_colorref(edge_hex) {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    34,
                    (&colorref as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }
    }
}

#[cfg(not(windows))]
fn apply_dwm_frame_specs(_win: &WebviewWindow, _dark: bool, _edge_hex: &str) {}

#[tauri::command]
fn apply_window_look(window: WebviewWindow, dark: bool, _ground: String, edge: String) {
    apply_dwm_frame_specs(&window, dark, &edge);
}

fn clamp_initial_height(win: &WebviewWindow) {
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

fn daemon_ui_port() -> u16 {
    std::env::var("DAUMHOST_UI_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7799)
}

fn daemon_ui_url() -> String {
    format!("http://127.0.0.1:{}", daemon_ui_port())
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

fn spawn_daemon_process(port: u16) -> Option<Child> {
    let bin = resolve_daemon_binary();
    let mut cmd = Command::new(&bin);
    cmd.env("DAUMHOST_SUPERVISED", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let child = cmd.spawn().ok()?;
    wait_for_daemon(port, 80);
    Some(child)
}

fn spawn_local_daemon_if_needed() -> Option<Child> {
    let port = daemon_ui_port();
    if daemon_is_listening(port) {
        return None;
    }
    spawn_daemon_process(port)
}

fn main() {
    let child_arc = Arc::new(Mutex::new(spawn_local_daemon_if_needed()));
    let shutting_down = Arc::new(AtomicBool::new(false));
    let ui_url = daemon_ui_url();

    let sup_child = child_arc.clone();
    let sup_stop = shutting_down.clone();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![apply_window_look])
        .manage(DaemonSupervisor {
            child: child_arc.clone(),
            shutting_down: shutting_down.clone(),
        })
        .setup(move |app| {
            let open_item = MenuItem::with_id(app, "open", "打开 daumhost", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &quit_item])?;

            let mut tray = TrayIconBuilder::new().menu(&menu).on_menu_event(|app, event| {
                match event.id.as_ref() {
                    "open" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "quit" => {
                        if let Some(state) = app.try_state::<DaemonSupervisor>() {
                            state.shutting_down.store(true, Ordering::SeqCst);
                            if let Ok(mut guard) = state.child.lock() {
                                if let Some(mut c) = guard.take() {
                                    let _ = c.kill();
                                }
                            }
                        }
                        app.exit(0);
                    }
                    _ => {}
                }
            });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray = tray.icon(icon);
            }
            let _ = tray.build(app);

            if let Some(win) = app.get_webview_window("main") {
                clamp_initial_height(&win);
                #[cfg(not(windows))]
                let _ = win.set_decorations(false);
                install_native_frameless_subclass(&win);
                apply_dwm_frame_specs(&win, false, "e6d9e7");
                if let Ok(parsed) = ui_url.parse() {
                    let _ = win.navigate(parsed);
                }
            }

            // Supervise daemon child: if daumhostd exits with code 42 after applying an update,
            // respawn the updated binary and reload the WebView automatically.
            let handle = app.handle().clone();
            let reload_url = ui_url.clone();
            std::thread::spawn(move || {
                let port = daemon_ui_port();
                loop {
                    std::thread::sleep(Duration::from_millis(400));
                    if sup_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let restart_needed = {
                        let mut guard = match sup_child.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        match guard.as_mut() {
                            Some(child) => match child.try_wait() {
                                Ok(Some(status)) => {
                                    *guard = None;
                                    status.code() == Some(EXIT_CODE_RESTART)
                                }
                                _ => false,
                            },
                            None => false,
                        }
                    };
                    if restart_needed && !sup_stop.load(Ordering::SeqCst) {
                        if let Some(new_child) = spawn_daemon_process(port) {
                            if let Ok(mut guard) = sup_child.lock() {
                                *guard = Some(new_child);
                            }
                            if let Some(win) = handle.get_webview_window("main") {
                                if let Ok(parsed) = reload_url.parse() {
                                    let _ = win.navigate(parsed);
                                }
                            }
                        }
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to run Daumhost desktop application");
}
