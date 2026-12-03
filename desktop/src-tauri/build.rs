// The page in the main window is served by the local service (a remote origin to Tauri): it may call only the
// commands listed here, and only those its capability grants (capabilities/).
fn main() {
    const COMMANDS: &[&str] = &[
        "pick_folder", "set_shortcuts", "save_as", "restart_service", "check_updates", "save_ui_state",
        "ack_ui_state", "last_folder", "remember_folder", "attention", "focus_window", "notify", "file_thumbnail",
        "read_dropped", "remember_session", "start_dragging", "toggle_maximize", "smoke_report",
        "notice_resize", "notice_open", "notice_cards", "recovery_details", "recovery_choice",
    ];
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)).expect("tauri build script");
}
