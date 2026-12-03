//! Installed releases look for a newer release on their channel and ask before downloading it and again before
//! restarting to install it. Installation waits for agent tasks and integrated terminals to finish, then shuts down
//! the old service. An installation that cannot replace itself (an unsigned Mac preview, an unknown Linux package)
//! is offered the official installer for this computer instead.
use crate::shell::{self, Shell};
use freehand_desktop_core::{http, updates as pick};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};

/// Chosen at build time by the release workflow, never inferred from the version.
pub const CHANNEL: &str = match option_env!("FREEHAND_UPDATE_CHANNEL") {
    Some(channel) => channel,
    None => "preview",
};
fn mac_signed() -> bool {
    option_env!("FREEHAND_MAC_SIGNED") == Some("true")
}

#[derive(Default)]
pub struct Updates {
    checking: AtomicBool,
    ready: Mutex<Option<(Update, Vec<u8>)>>,            // "Later" keeps the download for this session
}

async fn ask(app: &AppHandle, title: String, message: String, yes: &str, no: &str) -> bool {
    let (app, yes, no) = (app.clone(), yes.to_string(), no.to_string());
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

fn signed_feed(app: &AppHandle) -> bool {
    let key = app.config().plugins.0.get("updater").and_then(|c| c.get("pubkey")).and_then(|k| k.as_str());
    key.is_some_and(|key| !key.trim().is_empty())
}

/// What kind of installation this is, in the names the release uses.
fn package() -> &'static str {
    use tauri::utils::{config::BundleType, platform::bundle_type};
    match bundle_type() {
        Some(BundleType::Deb) => "deb",
        Some(BundleType::Rpm) => "rpm",
        Some(BundleType::AppImage) => "appimage",
        Some(BundleType::Msi) => "msi",
        Some(BundleType::Nsis) => "nsis",
        _ if cfg!(windows) => "nsis",
        _ => "",
    }
}

/// This computer's architecture: an Intel build running under Rosetta updates to the Apple Silicon one.
fn arch() -> &'static str {
    let translated = cfg!(target_os = "macos") && std::env::consts::ARCH == "x86_64"
        && std::process::Command::new("/usr/sbin/sysctl").args(["-n", "sysctl.proc_translated"]).output()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim() == "1").unwrap_or(false);
    if translated { "aarch64" } else { std::env::consts::ARCH }
}

async fn releases() -> Result<Vec<Value>, String> {
    let url = pick::discovery_url(CHANNEL).ok_or("Invalid update channel")?;
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]                            // the provider the updater plugin installs as well
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let client = reqwest::Client::builder().user_agent("Freehand-desktop").timeout(Duration::from_secs(20))
        .build().map_err(|e| e.to_string())?;
    let reply = client.get(url).header("Accept", "application/vnd.github+json").send().await
        .map_err(|e| e.to_string())?;
    if reply.status() == reqwest::StatusCode::NOT_FOUND && CHANNEL == "stable" {
        return Ok(vec![]);                              // no stable release yet
    }
    if !reply.status().is_success() { return Err("Release discovery failed".into()); }
    let data: Value = serde_json::from_slice(&reply.bytes().await.map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    match data {
        Value::Array(list) => Ok(list),
        Value::Object(_) if CHANNEL == "stable" => Ok(vec![data]),
        _ => Err("Invalid release response".into()),
    }
}

/// The official installer for this computer, opened in the browser after the person agrees.
async fn manual(app: &AppHandle, release: &Value, reason: &str) -> String {
    let version = release["tag_name"].as_str().unwrap_or("").trim_start_matches('v').to_string();
    let (url, found) = pick::download_url(release, std::env::consts::OS, arch(), package());
    let detail = if found { "Download the installer for this computer, then install it manually." }
                 else { "No matching installer was found. Open the release page to review supported platforms." };
    let open = if found { "Open installer download" } else { "Open release page" };
    if !ask(app, format!("Freehand {version} is available"), format!("{reason}\n{detail}"), open, "Later").await {
        return "Update postponed.".into();
    }
    let _ = app.opener().open_url(url, None::<&str>);
    "Opened the official download. Finish tasks and close Freehand before replacing the app.".into()
}

async fn install(app: &AppHandle) -> String {
    let shell = app.state::<Shell>();
    let Some((update, bytes)) = shell.updates.ready.lock().unwrap().clone() else {
        return "No update is ready.".into();
    };
    if !ask(app, format!("Freehand {} is ready", update.version),
            "Installation waits until tasks and integrated terminals are finished.".into(),
            "Restart and install", "Later").await {
        return "Update downloaded. Check for updates again when ready to install.".into();
    }
    let mut stopped = false;
    let result: Result<(), String> = async {
        if let Some(address) = shell.address() {
            let health = http::call(&address, "/api/ping", None, Duration::from_secs(10))?;
            if health.get("busy").and_then(Value::as_bool) != Some(false) {
                return Err("busy".into());
            }
            if let Some(win) = shell::main_window(app) {
                win.eval("keepDraft(); saveDrafts(); window.freehandStorage?.flush()").map_err(|e| e.to_string())?;
                std::thread::sleep(Duration::from_millis(500));
            }
            http::call(&address, "/api/shutdown", Some(&json!({})), Duration::from_secs(10))?;
            stopped = true;
        }
        update.install(&bytes).map_err(|e| e.to_string())
    }.await;
    match result {
        Ok(()) => app.restart(),
        Err(reason) if reason == "busy" => {
            "Finish running tasks and close integrated terminals before installing.".into()
        }
        Err(_) => {
            if stopped {
                let handle = app.clone();     // Service Health & Recovery remains if this fails too
                let _ = tauri::async_runtime::spawn_blocking(move || shell::restart(&handle, false)).await;
            }
            "Installation could not start. Your update is kept; check Service Health and try again.".into()
        }
    }
}

pub async fn check(app: &AppHandle) -> String {
    let shell = app.state::<Shell>();
    if shell.development {
        return "Updates are available in installed releases, not development builds.".into();
    }
    if shell.updates.checking.swap(true, Ordering::SeqCst) {
        return "An update check is already running.".into();
    }
    let message = run(app).await.unwrap_or_else(|_| {
        "Update check failed. Check your connection and try again; no update was installed.".into()
    });
    shell.updates.checking.store(false, Ordering::SeqCst);
    message
}

async fn run(app: &AppHandle) -> Result<String, String> {
    let shell = app.state::<Shell>();
    if shell.updates.ready.lock().unwrap().is_some() {
        return Ok(install(app).await);
    }
    let current = app.package_info().version.to_string();
    let Some(release) = pick::latest_release(&releases().await?, &current, CHANNEL)? else {
        return Ok(format!("You're up to date on the {CHANNEL} channel."));
    };
    let os = std::env::consts::OS;
    if !pick::installs_in_place(os, package(), mac_signed()) || !signed_feed(app) {
        let reason = if os == "macos" && !mac_signed() {
            "This Mac build cannot install updates in place: a Developer ID signature is required."
        } else { "This package cannot install updates in place." };
        return Ok(manual(app, &release, reason).await);
    }
    let tag = release["tag_name"].as_str().unwrap_or("").to_string();
    let found = async {
        // pinned to the chosen release, not GitHub's stable-only /latest address
        let feed = pick::feed_url(&tag).parse().map_err(|_| "Invalid feed".to_string())?;
        let mut builder = app.updater_builder().endpoints(vec![feed]).map_err(|e| e.to_string())?;
        if cfg!(target_os = "macos") {
            builder = builder.target(format!("darwin-{}", arch()));
        }
        let updater = builder.build().map_err(|e| e.to_string())?;
        let update = updater.check().await.map_err(|e| e.to_string())?.ok_or("Missing update metadata")?;
        if format!("v{}", update.version) != tag { return Err("Missing update metadata".to_string()); }
        Ok(update)
    }.await;
    let Ok(update) = found else {
        return Ok(manual(app, &release, "Automatic update failed. Check your connection or use the official \
                                         installer.").await);
    };
    if !ask(app, format!("Freehand {} is available", update.version),
            "Download the update? You will be asked again before restarting to install.".into(), "Download", "Later")
        .await {
        return Ok("Update postponed.".into());
    }
    let Ok(bytes) = update.download(|_, _| {}, || {}).await else {
        return Ok(manual(app, &release, "Automatic update failed. Check your connection or use the official \
                                         installer.").await);
    };
    *shell.updates.ready.lock().unwrap() = Some((update, bytes));
    Ok(install(app).await)
}
