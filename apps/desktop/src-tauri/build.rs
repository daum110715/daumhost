fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "apply_window_look",
            "open_browser",
            "open_log",
            "elevate_restart",
        ])),
    )
    .expect("failed to build Daumhost desktop permissions");
}
