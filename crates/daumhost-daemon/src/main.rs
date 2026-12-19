mod service;
mod ui_server;

use daumhost_core::protocol::{DEFAULT_UI_PORT, DEFAULT_WORKER_PORT};
use daumhost_platform::NativePlatform;
use daumhost_transport::local_http::serve_local_http;
use daumhost_transport::via_proxy::run_via_proxy;
use service::DaemonApp;
use std::path::PathBuf;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "daumhost_daemon=info,daumhost_transport=info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();

    if matches!(args.first().map(|s| s.as_str()), Some("--version" | "-V")) {
        println!("daumhostd {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if args.first().map(|s| s.as_str()) == Some("via") {
        let Some(url) = args.get(1) else {
            eprintln!("usage: daumhostd via http://<host>/<token>");
            std::process::exit(2);
        };
        if let Err(e) = run_via_proxy(url).await {
            eprintln!("via: {e}");
            std::process::exit(1);
        }
        return;
    }

    let worker_only = args.first().map(|s| s.as_str()) == Some("worker");
    let worker_port = parse_u16_flag(&args, "--port")
        .or_else(|| parse_u16_flag(&args, "--worker-port"))
        .or_else(|| env_u16("DAUMHOST_PORT"))
        .unwrap_or(DEFAULT_WORKER_PORT);
    let ui_port = parse_u16_flag(&args, "--ui-port")
        .or_else(|| env_u16("DAUMHOST_UI_PORT"))
        .unwrap_or(DEFAULT_UI_PORT);
    if let Some(delay_ms) = env_u64("DAUMHOST_RESTART_DELAY_MS") {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms.min(5000))).await;
    }

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| cwd.clone());
    let root_dir = exe_dir.clone();
    let data_dir = parse_path_flag(&args, "--data-dir")
        .or_else(|| env_path("DAUMHOST_DATA_DIR"))
        .unwrap_or_else(|| resolve_default_data_dir(&cwd));
    let web_dist = parse_path_flag(&args, "--web-dist")
        .or_else(|| env_path("DAUMHOST_WEB_DIST"))
        .unwrap_or_else(|| resolve_default_web_dist(&exe_dir, &cwd));

    // Rotate daumhost.log if > 1 MB and install a panic hook writing crashes to the log file.
    let _ = std::fs::create_dir_all(&data_dir);
    let log_path = data_dir.join("daumhost.log");
    rotate_log_if_large(&log_path, 1_048_576);
    install_panic_log_hook(log_path.clone());
    daumhost_core::update::clear_old_backups(&root_dir);
    if let Some(desktop_exe) = env_path("DAUMHOST_DESKTOP_EXE") {
        if let Some(parent) = desktop_exe.parent() {
            daumhost_core::update::clear_old_backups(parent);
        }
    }

    let platform = Arc::new(NativePlatform::new());
    maybe_migrate_legacy_config(&data_dir);
    let app = DaemonApp::new(root_dir, data_dir, platform);
    app.set_web_dist(web_dist.clone());

    if worker_only {
        tracing::info!("daumhostd worker listening on 127.0.0.1:{worker_port}");
        if let Err(e) = serve_local_http(worker_port, app.clone(), app.sessions.clone()).await {
            eprintln!("worker failed: {e}");
            std::process::exit(1);
        }
        return;
    }

    app.start_telemetry_loop();
    app.start_tunnel(worker_port);
    app.start_relay(worker_port);
    app.start_background_loops();
    app.note(
        "daumhost",
        &format!("daumhostd 已启动，任务服务 127.0.0.1:{worker_port}，窗口地址 http://127.0.0.1:{ui_port}"),
    );

    let worker_app = app.clone();
    let worker_sessions = app.sessions.clone();
    let worker_task = tokio::spawn(async move {
        loop {
            match serve_local_http(worker_port, worker_app.clone(), worker_sessions.clone()).await {
                Ok(()) => break,
                Err(e) => {
                    let msg = if e.kind() == std::io::ErrorKind::AddrInUse {
                        format!("端口 {worker_port} 已被占用，可能另有一个 daumhostd 正在运行")
                    } else {
                        e.to_string()
                    };
                    worker_app.set_worker_error(Some(msg.clone()));
                    worker_app.note(
                        "daumhost",
                        &format!("任务服务无法启动：{msg}。10 秒后重试"),
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
            }
        }
    });

    let ui_task = tokio::spawn(async move {
        if let Err(e) = ui_server::serve_ui(ui_port, app, web_dist).await {
            tracing::error!("UI HTTP server exited: {e}");
        }
    });

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("received Ctrl-C, shutting down daumhostd");
        }
        _ = worker_task => {}
        _ = ui_task => {}
    }
}

fn parse_u16_flag(args: &[String], flag: &str) -> Option<u16> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .and_then(|w| w[1].parse::<u16>().ok())
}

fn parse_path_flag(args: &[String], flag: &str) -> Option<PathBuf> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| PathBuf::from(&w[1]))
}

fn env_u16(key: &str) -> Option<u16> {
    std::env::var(key).ok().and_then(|v| v.parse::<u16>().ok())
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
}

fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key).ok().and_then(|v| v.parse::<u64>().ok())
}

fn resolve_default_data_dir(cwd: &std::path::Path) -> PathBuf {
    // Preserve repo-local dev directory when running inside a source checkout
    if cwd.join("Cargo.toml").exists() || cwd.join(".tools").exists() {
        return cwd.join(".tools/remote");
    }
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("daumhost");
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("daumhost");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".local/share/daumhost");
            }
        }
    }
    cwd.join(".tools/remote")
}

fn rotate_log_if_large(log_path: &std::path::Path, max_bytes: u64) {
    let Ok(meta) = std::fs::metadata(log_path) else {
        return;
    };
    if meta.len() <= max_bytes {
        return;
    }
    let backup = log_path.with_file_name("daumhost.old.log");
    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::rename(log_path, &backup);
}

fn install_panic_log_hook(log_path: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(f, "{}  PANIC: {info}", chrono::Local::now().to_rfc3339());
        }
        prev(info);
    }));
}

fn copy_dir_recursive_missing(src: &std::path::Path, dst: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(src) else {
        return;
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive_missing(&from, &to);
        } else if from.is_file() && !to.exists() {
            let _ = std::fs::copy(&from, &to);
        }
    }
}

fn maybe_migrate_legacy_config(data_dir: &std::path::Path) {
    let target = data_dir.join("config.json");
    let mut existing_device_id: Option<String> = None;
    if target.exists() {
        let existing = daumhost_core::config::AppConfig::load(&target);
        if !existing.ssh.target.trim().is_empty() || !existing.workspaces.is_empty() {
            return;
        }
        existing_device_id = existing.device_id;
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            if !local.trim().is_empty() {
                candidates.push(
                    PathBuf::from(&local).join("Programs/daumhost/.tools/remote/config.json"),
                );
            }
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                candidates.push(
                    PathBuf::from(&appdata).join("daumhost-backup-0.8.14/config.json"),
                );
            }
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            candidates.push(PathBuf::from(home).join(".tools/remote/config.json"));
        }
    }
    for src in candidates {
        if src.exists() {
            let mut migrated = daumhost_core::config::AppConfig::load(&src);
            if migrated.ssh.target.trim().is_empty() && migrated.workspaces.is_empty() {
                continue;
            }
            if migrated.device_id.is_none() {
                migrated.device_id = existing_device_id.clone();
            }
            let _ = std::fs::create_dir_all(data_dir);
            match migrated.save(&target) {
                Ok(_) => {
                    if let Some(src_dir) = src.parent() {
                        let legacy_out = src_dir.join("out");
                        if legacy_out.is_dir() && !data_dir.join("out").exists() {
                            copy_dir_recursive_missing(&legacy_out, &data_dir.join("out"));
                        }
                        let legacy_log = src_dir.join("daumhost.log");
                        let dst_log = data_dir.join("daumhost.log");
                        if legacy_log.is_file() && !dst_log.exists() {
                            let _ = std::fs::copy(&legacy_log, &dst_log);
                        }
                        let legacy_no_elev = src_dir.join("no-elevate");
                        let dst_no_elev = data_dir.join("no-elevate");
                        if legacy_no_elev.is_file() && !dst_no_elev.exists() {
                            let _ = std::fs::copy(&legacy_no_elev, &dst_no_elev);
                        }
                    }
                    tracing::info!(
                        "migrated legacy v0.8.x config from {} to {}",
                        src.display(),
                        target.display()
                    );
                    return;
                }
                Err(e) => {
                    tracing::warn!("failed to migrate legacy config {}: {e}", src.display());
                }
            }
        }
    }
}

fn resolve_default_web_dist(exe_dir: &std::path::Path, cwd: &std::path::Path) -> PathBuf {
    let candidates = [
        exe_dir.join("web"),
        exe_dir.join("resources/web"),
        cwd.join("apps/web/dist"),
        exe_dir.join("../web"),
    ];
    for c in candidates {
        if c.join("index.html").exists() {
            return c;
        }
    }
    cwd.join("apps/web/dist")
}
