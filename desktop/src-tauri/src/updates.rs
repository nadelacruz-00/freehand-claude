//! Installed releases look for a signed update and ask before downloading it and before restarting to install it.
//! Installation waits for agent tasks and integrated terminals to finish, then shuts down the old service.
use crate::shell::{self, Shell};
use freehand_desktop_core::http;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_updater::UpdaterExt;

#[derive(Default)]
pub struct Updates {
    checking: AtomicBool,
}

async fn ask(app: &AppHandle, title: String, message: &str, yes: &str, no: &str) -> bool {
    let (app, message, yes, no) = (app.clone(), message.to_string(), yes.to_string(), no.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().message(message).title(title).kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(yes.clone(), no));
        if let Some(win) = shell::main_window(&app) { dialog = dialog.parent(&win); }
        match dialog.blocking_show_with_result() {
            MessageDialogResult::Ok | MessageDialogResult::Yes => true,
            MessageDialogResult::Custom(label) => label == yes,
            _ => false,
        }
    }).await.unwrap_or(false)
}

pub fn tell_result(app: &AppHandle, message: &str) {
    let mut dialog = app.dialog().message(message).title("Freehand").kind(MessageDialogKind::Info);
    if let Some(win) = shell::main_window(app) { dialog = dialog.parent(&win); }
    dialog.show(|_| {});
}

fn signed(app: &AppHandle) -> bool {
    let key = app.config().plugins.0.get("updater").and_then(|c| c.get("pubkey")).and_then(|k| k.as_str());
    key.is_some_and(|key| !key.trim().is_empty())
}

pub async fn check(app: &AppHandle) -> String {
    let shell = app.state::<Shell>();
    if shell.development {
        return "Updates are available in installed releases, not development builds.".into();
    }
    if !signed(app) {
        return "This build has no update signing key, so it cannot check for updates.".into();
    }
    if shell.updates.checking.swap(true, Ordering::SeqCst) {
        return "An update check is already running.".into();
    }
    let message = run(app).await.unwrap_or_else(|_| {
        "Update check failed. Check your connection and the configured release feed.".into()
    });
    shell.updates.checking.store(false, Ordering::SeqCst);
    message
}

async fn run(app: &AppHandle) -> Result<String, String> {
    let shell = app.state::<Shell>();
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let Some(update) = update else { return Ok("You're up to date.".into()) };
    let detail = "Download the signed update? Installation waits until tasks and integrated terminals are finished.";
    if !ask(app, format!("Freehand {} is available", update.version), detail, "Download", "Later").await {
        return Ok("Update postponed.".into());
    }
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    if ask(app, "Update ready".into(), "Restart Freehand to install the update?", "Restart and install", "Later")
        .await {
        if let Some(address) = shell.address() {
            let health = http::call(&address, "/api/ping", None, Duration::from_secs(10))?;
            if health.get("busy").and_then(|b| b.as_bool()).unwrap_or(false) {
                return Ok("Finish running tasks and close integrated terminals before installing.".into());
            }
            if let Some(win) = shell::main_window(app) {
                let _ = win.eval("try { keepDraft(); saveDrafts(); window.freehandStorage?.flush(); } catch {}");
                std::thread::sleep(Duration::from_millis(500));
            }
            http::call(&address, "/api/shutdown", Some(&json!({})), Duration::from_secs(10))?;
        }
        update.install(bytes).map_err(|e| e.to_string())?;
        app.restart();
    }
    Ok("Update downloaded. Check for updates again when you are ready to install.".into())
}
