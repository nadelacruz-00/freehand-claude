//! Freehand's desktop app: a window around `freehand web`.
//!
//! The shell has no agent logic. It asks the bundled (or development) CLI for the browser interface's server running
//! in the background (`freehand web --background`, which starts one when there is none), and shows its page. The
//! server outlives the app: quitting it, or closing its window, leaves running turns running, and opening it again
//! shows them. The server ends by itself once idle. Sessions, settings and credentials are the terminal's, in
//! ~/.freehand. On Windows the CLI runs in WSL2 (`wsl.exe`), which shares 127.0.0.1 with Windows.
use crate::{menu, notice::Notices, updates};
use fhcore::{cli, http, recovery, shortcuts, state, wsl};
use freehand_desktop_core as fhcore;
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, DragDropEvent, Manager, RunEvent, Webview, WebviewUrl,
            WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

pub const INSTALL: &str = "curl -LsSf https://raw.githubusercontent.com/microsoft/FreeHand/main/install.sh | sh";
// A build of a fork installs the same source in WSL2: the release workflow names it.
const INSTALL_SPEC: Option<&str> = option_env!("FREEHAND_INSTALL_SPEC");
const BRIDGE: &str = include_str!("../../ui/bridge.js");
const IMAGE_LIMIT: u64 = 4_000_000;                     // the page's own limits (app.js): images, then text
const TEXT_LIMIT: u64 = 200_001;
// After an app update a busy older service keeps serving until its work ends; the page says why.
pub const STALE_NOTICE: &str = "notice(document.documentElement.lang === 'zh-CN' ? \
    '应用已更新，本地服务将在当前任务结束后自动切换到新版。' : \
    'The app was updated. The local service will switch to the new version when running tasks finish.');";
const SMOKE_SCRIPT: &str = r#"new Promise((resolve) => { const started = Date.now();
  const check = () => typeof view !== "undefined" && view.overview || Date.now() - started > 10000
    ? resolve() : setTimeout(check, 100); check(); }).then(() => window.__TAURI_INTERNALS__.invoke("smoke_report",
  { report: { title: document.title, page: Boolean(document.getElementById("app")),
    bridge: typeof window.freehandDesktop?.pickFolder, about: document.getElementById("about")?.textContent,
    headerButtons: document.querySelectorAll(".head-tools > button").length,
    workspaceOverview: Boolean(document.querySelector(".workspace-menu.icon")),
    ready: typeof view !== "undefined" && Boolean(view.overview),
    signedIn: !location.search.includes("token=") } }));"#;

pub struct Shell {
    data: PathBuf,                                      // the app's own folder: state.json, draft-recovery.json
    pub smoke: bool,                                    // load the page, report, quit: for checking a build
    pub development: bool,                              // run from source or built by `npm run app`
    from_source: bool,
    address: Mutex<Option<String>>,                     // the service's address, token included
    allowed: Mutex<Option<String>>,                     // the origin of the page in the window
    upstream: Arc<Mutex<String>>,                       // where the development proxy forwards to
    proxy: Mutex<Option<u16>>,
    bin: Mutex<Option<PathBuf>>,
    unseen: Mutex<u32>,
    restarting: Mutex<()>,
    keeping: AtomicBool,
    stale: AtomicBool,                                  // a busy older build serves the page until it is idle
    shown: AtomicBool,
    reported: AtomicBool,
    dropped: Mutex<Vec<PathBuf>>,                       // the last drop: the only files the page may read
    error: Mutex<String>,                               // why the service did not start, for the recovery window
    wsl: AtomicBool,                                    // the service runs in WSL2: the page uses Linux paths
    keeper: Mutex<Option<Child>>,                       // keeps WSL2 running while the app is open
    pub zoom: Mutex<f64>,
    pub notices: Notices,
    pub updates: updates::Updates,
}

type Reply<T> = Result<T, String>;

impl Shell {
    fn state_file(&self) -> PathBuf {
        self.data.join("state.json")
    }

    fn recovery_file(&self) -> PathBuf {
        self.data.join("draft-recovery.json")
    }

    pub fn state(&self) -> Map<String, Value> {
        state::read(&self.state_file())
    }

    fn remember(&self, key: &str, value: Value) {
        state::remember_one(&self.state_file(), key, value);
    }

    pub fn address(&self) -> Option<String> {
        self.address.lock().unwrap().clone()
    }

    fn set_address(&self, address: &str) {
        *self.address.lock().unwrap() = Some(address.to_string());
        if let Ok(url) = tauri::Url::parse(address) {
            *self.upstream.lock().unwrap() = format!("127.0.0.1:{}", url.port().unwrap_or(80));
        }
        *self.allowed.lock().unwrap() = Some(fhcore::origin(&self.page_url(address)));
    }

    /// The page's address: the service's, or the development proxy's in front of it.
    fn page_url(&self, address: &str) -> String {
        match *self.proxy.lock().unwrap() {
            Some(port) => format!("http://127.0.0.1:{port}/?token={}", fhcore::token(address)),
            None => address.to_string(),
        }
    }

    fn allowed_origin(&self) -> Option<String> {
        self.allowed.lock().unwrap().clone()
    }
}

/// Commands from the main window come from Freehand's own page or not at all.
fn trusted(webview: &Webview, shell: &Shell) -> Reply<()> {
    let page = webview.url().map(|url| url.to_string()).unwrap_or_default();
    if webview.label() == "main" && fhcore::trusted(&page, shell.allowed_origin().as_deref()) {
        Ok(())
    } else {
        Err("Untrusted window".into())
    }
}

fn from(webview: &Webview, label: &str) -> Reply<()> {
    if webview.label() == label { Ok(()) } else { Err("Untrusted window".into()) }
}

pub fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

/// Asks the page to do something its own keys also do: "new", "settings", "find" (sessions), "findtext",
/// "findnext", "findprev" (the conversation), "sidebar", "workbench" with a panel, "session" with an id, or
/// "folder" with a path.
pub fn tell(app: &AppHandle, name: &str, value: Value) {
    if let Some(win) = main_window(app) {
        let _ = win.eval(format!("window.__freehandShell && window.__freehandShell.command({}, {value})",
                                 json!(name)));
    }
}

pub fn bring_forward(app: &AppHandle) {
    if let Some(win) = main_window(app) {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn freehand_home(app: &AppHandle) -> PathBuf {
    std::env::var_os("FREEHAND_HOME").map(PathBuf::from)
        .unwrap_or_else(|| app.path().home_dir().unwrap_or_default().join(".freehand"))
}

fn find_freehand(app: &AppHandle, shell: &Shell) -> Option<PathBuf> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let lookup = cli::Lookup {
        explicit: std::env::var("FREEHAND_BIN").ok(),
        source_checkout: shell.from_source.then_some(checkout),
        resources: app.path().resource_dir().ok(),
        chosen: shell.state().get("cli").and_then(Value::as_str).map(String::from),
        path: std::env::var("PATH").unwrap_or_default(),
        home: app.path().home_dir().unwrap_or_default(),
    };
    cli::find(&lookup, cli::is_executable)
}

/// The page's address (the background server's, started when there is none), and whether a busy older build is
/// still serving it.
fn start_server(mut command: Command) -> Reply<(String, bool)> {
    let name = command.get_program().to_string_lossy().into_owned();
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = command.spawn().map_err(|e| format!("{name}: {e}"))?;
    // The server it starts may keep these pipes open: read them aside, and wait for the command itself.
    let collect = |mut pipe: Box<dyn Read + Send>| {
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink = out.clone();
        thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buffer) {
                if n == 0 { break; }
                sink.lock().unwrap().extend_from_slice(&buffer[..n]);
            }
        });
        out
    };
    let out = collect(Box::new(child.stdout.take().expect("piped stdout")));
    let err = collect(Box::new(child.stderr.take().expect("piped stderr")));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? { break status; }
        if started.elapsed() > Duration::from_secs(45) {
            let _ = child.kill();
            return Err("Local service startup timed out (45 seconds).".into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    thread::sleep(Duration::from_millis(50));           // what was written just before it ended
    let stdout = wsl::decode(&out.lock().unwrap());
    if let Some(server) = fhcore::parse_server(&stdout) {
        return Ok(server);
    }
    let stderr = wsl::decode(&err.lock().unwrap());
    let tail: String = stderr.trim().chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
    if !tail.is_empty() { return Err(tail); }
    if status.success() { return Err("The CLI returned an invalid local service address.".into()); }
    Err(format!("freehand web --background exited with status {}", status.code().unwrap_or(-1)))
}

fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);            // CREATE_NO_WINDOW: no console flashes up from a GUI app
    }
    let _ = command;
}

/// The command that starts (or finds) the service: `freehand web --background`, in WSL2 on Windows.
fn start(app: &AppHandle, shell: &Shell) -> Reply<(String, bool)> {
    let home = app.path().home_dir().unwrap_or_default();
    if shell.wsl.load(Ordering::SeqCst) {
        keep_wsl(shell);
        let folder = shell.state().get("folder").and_then(Value::as_str).map(String::from);
        let mut command = Command::new(wsl::PROGRAM);
        command.args(wsl::service_args(folder.as_deref())).current_dir(&home);
        return start_server(command).map_err(|error| wsl::explain(&error, None, &install_command()).unwrap_or(error));
    }
    let bin = shell.bin.lock().unwrap().clone().ok_or_else(|| "The bundled CLI is missing. Reinstall Freehand, or \
                                                                choose an existing CLI for development.".to_string())?;
    let mut command = Command::new(&bin);
    command.args(["web", "--background"]).current_dir(state::launch_folder(&shell.state(), &home));
    start_server(command)
}

/// WSL2 stops a distribution, and the service in it, soon after its last `wsl.exe` ends: one stays while the app
/// runs. It ends with the app, whose end closes its input.
fn keep_wsl(shell: &Shell) {
    let mut keeper = shell.keeper.lock().unwrap();
    if keeper.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None))) { return; }
    let mut command = Command::new(wsl::PROGRAM);
    command.args(wsl::KEEPER).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    no_window(&mut command);
    *keeper = command.spawn().ok();
}

/// A path for the service: the one WSL2 sees when it runs there.
fn for_service(shell: &Shell, path: &str) -> String {
    if shell.wsl.load(Ordering::SeqCst) { wsl::linux_path(path).unwrap_or_else(|| path.to_string()) }
    else { path.to_string() }
}

fn install_command() -> String {
    match INSTALL_SPEC.filter(|spec| !spec.is_empty()) {
        Some(spec) => INSTALL.replace("| sh", &format!("| FREEHAND_INSTALL_SPEC='{spec}' sh")),
        None => INSTALL.to_string(),
    }
}

fn replay_recovery(shell: &Shell, address: &str) -> Reply<()> {
    let changes = recovery::read(&shell.recovery_file());
    if !changes.is_empty() {
        http::call(address, "/api/workbench/state", Some(&json!({ "changes": changes })), Duration::from_secs(10))?;
        recovery::ack(&shell.recovery_file(), &changes)?;
    }
    Ok(())
}

/// Starts (or finds) the service and opens the window; on failure, the recovery window says why.
pub fn launch(app: AppHandle) {
    thread::spawn(move || {
        let shell = app.state::<Shell>();
        // On Windows the CLI runs in WSL2, unless one is named (FREEHAND_BIN) or chosen in the recovery window.
        let named = std::env::var_os("FREEHAND_BIN").is_some() || shell.state().get("cli").is_some();
        shell.wsl.store(cfg!(windows) && !named && !shell.from_source, Ordering::SeqCst);
        *shell.bin.lock().unwrap() = find_freehand(&app, &shell);
        let started = start(&app, &shell);
        match started {
            Ok((address, stale)) => {
                shell.stale.store(stale, Ordering::SeqCst);
                shell.set_address(&address);
                let _ = replay_recovery(&shell, &address);
                let session = shell.state().get("session").and_then(Value::as_str).unwrap_or("").to_string();
                let url = shell.page_url(&address) + &session;
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if let Err(error) = create_window(&handle, &url) {
                        eprintln!("Freehand: could not open its window: {error}");
                        handle.exit(1);
                    }
                    if let Some(recovery) = handle.get_webview_window("recovery") {
                        let _ = recovery.close();
                    }
                });
                keep_server(app.clone());
                if !shell.development && !shell.smoke {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio_sleep(Duration::from_secs(15)).await;
                        let _ = updates::check(&handle).await;
                    });
                }
            }
            Err(error) => {
                if shell.smoke {
                    eprintln!("{error}");
                    app.exit(1);
                    return;
                }
                *shell.error.lock().unwrap() = error;
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || show_recovery(&handle));
            }
        }
    });
}

async fn tokio_sleep(duration: Duration) {
    let _ = tauri::async_runtime::spawn_blocking(move || thread::sleep(duration)).await;
}

fn show_recovery(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("recovery") {
        let _ = win.eval("location.reload()");
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, "recovery", WebviewUrl::App("recovery.html".into()))
        .title("Freehand recovery").inner_size(560.0, 460.0).resizable(false).center().build();
    if built.is_err() {
        app.exit(1);
    }
}

fn create_window(app: &AppHandle, url: &str) -> tauri::Result<()> {
    let shell = app.state::<Shell>();
    let saved = shell.state();
    let bounds = saved.get("bounds").cloned().unwrap_or(Value::Null);
    let number = |key: &str| bounds.get(key).and_then(Value::as_f64);
    let target: tauri::Url = url.parse().map_err(|_| tauri::Error::InvalidWebviewUrl("page address"))?;
    let (navigation, new_window, loaded) = (app.clone(), app.clone(), app.clone());
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(target))
        .title("Freehand")
        .inner_size(number("width").unwrap_or(1280.0), number("height").unwrap_or(860.0))
        .min_inner_size(420.0, 480.0)
        // shown once the page has drawn its first frame, never as an empty window first
        .visible(false)
        .initialization_script(format!("{}({});", BRIDGE.trim_end(), json!(node_platform())))
        // The window shows Freehand's own page and nothing else: links the model writes open in the browser.
        .on_navigation(move |url| {
            let allowed = navigation.state::<Shell>().allowed_origin();
            // the service's HTML previews load in a sandboxed frame, which the webview also asks about
            if fhcore::trusted(url.as_str(), allowed.as_deref()) || fhcore::html_preview(url.as_str()) { return true; }
            open_external(&navigation, url.as_str());
            false
        })
        .on_new_window(move |url, _| {
            open_external(&new_window, url.as_str());
            NewWindowResponse::Deny
        })
        .on_page_load(move |win, payload| {
            if payload.event() != PageLoadEvent::Finished { return; }
            let shell = loaded.state::<Shell>();
            if shell.stale.load(Ordering::SeqCst) { let _ = win.eval(STALE_NOTICE); }
            if shell.smoke {
                if !shell.reported.swap(true, Ordering::SeqCst) { let _ = win.eval(SMOKE_SCRIPT); }
            } else if !shell.shown.swap(true, Ordering::SeqCst) {
                let _ = win.show();
                let _ = win.set_focus();
            }
        });
    if let (Some(x), Some(y)) = (number("x"), number("y")) {
        builder = builder.position(x, y);
    }
    #[cfg(target_os = "macos")]
    {
        // the page draws its own top edge and the window's buttons sit in the sidebar
        builder = builder.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(16.0, 20.0));
    }
    let win = builder.build()?;
    // until the page draws, and while it is resized, the window is the colour of the system's appearance
    let dark = matches!(win.theme(), Ok(tauri::Theme::Dark));
    let colour = if dark { tauri::window::Color(15, 15, 17, 255) } else { tauri::window::Color(255, 255, 255, 255) };
    let _ = win.set_background_color(Some(colour));
    if shell.smoke {
        let handle = app.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(60));
            eprintln!("The page did not report within 60 seconds.");
            handle.exit(1);
        });
    } else {
        // a page that failed to load, or never drew, still gets its window
        let handle = app.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(10));
            let shell = handle.state::<Shell>();
            if !shell.shown.swap(true, Ordering::SeqCst) {
                if let Some(win) = main_window(&handle) { let _ = win.show(); }
            }
        });
    }
    let events = app.clone();
    win.on_window_event(move |event| window_event(&events, event));
    Ok(())
}

fn window_event(app: &AppHandle, event: &WindowEvent) {
    let shell = app.state::<Shell>();
    if let WindowEvent::Destroyed = event {
        app.exit(0);                                    // the hidden notice window must not keep the app open
        return;
    }
    let Some(win) = main_window(app) else { return };
    match event {
        WindowEvent::Focused(true) => {
            shell.notices.clear(app);
            *shell.unseen.lock().unwrap() = 0;
            #[cfg(target_os = "macos")]
            let _ = win.set_badge_count(None);
            let _ = win.request_user_attention(None);
        }
        WindowEvent::CloseRequested { .. } => {
            let full = win.is_fullscreen().unwrap_or(false) || win.is_maximized().unwrap_or(false);
            if let (false, false, Ok(scale), Ok(place), Ok(size)) =
                (shell.smoke, full, win.scale_factor(), win.outer_position(), win.inner_size()) {
                let place = place.to_logical::<f64>(scale);
                let size = size.to_logical::<f64>(scale);
                shell.remember("bounds", json!({ "x": place.x, "y": place.y, "width": size.width,
                                                 "height": size.height }));
            }
        }
        WindowEvent::DragDrop(drop) => dropped(app, &shell, &win, drop),
        _ => {}
    }
}

/// The system's drop arrives here, not at the page: the bridge gives the page the events it listens for.
fn dropped(app: &AppHandle, shell: &Shell, win: &WebviewWindow, event: &DragDropEvent) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let at = |position: &tauri::PhysicalPosition<f64>| {
        let point = position.to_logical::<f64>(scale);
        (point.x, point.y)
    };
    let (kind, (x, y), entries) = match event {
        DragDropEvent::Enter { position, .. } => ("enter", at(position), Value::Null),
        DragDropEvent::Leave => ("leave", (-1.0, -1.0), Value::Null),
        DragDropEvent::Drop { paths, position } => {
            *shell.dropped.lock().unwrap() = paths.clone();
            let entries: Vec<Value> = paths.iter().map(|path| {
                let meta = std::fs::metadata(path).ok();
                let size = meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()).unwrap_or(0);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let image = ["png", "jpg", "jpeg", "gif", "webp"].contains(&extension(path).as_str());
                let read = meta.is_some_and(|m| m.is_file())
                    && (size <= TEXT_LIMIT || (image && size <= IMAGE_LIMIT));
                let local = path.to_string_lossy();
                json!({ "path": local, "servicePath": for_service(shell, &local), "name": name, "size": size,
                        "read": read })
            }).collect();
            ("drop", at(position), Value::Array(entries))
        }
        _ => return,
    };
    let _ = app;
    let _ = win.eval(format!("window.__freehandShell && window.__freehandShell.drag({}, {x}, {y}, {entries})",
                             json!(kind)));
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn open_external(app: &AppHandle, url: &str) {
    if url.starts_with("http://") || url.starts_with("https://") {
        let _ = app.opener().open_url(url, None::<&str>);
    }
}

/// While the app is open it says so to the server every minute (an idle server with no one looking ends). If the
/// server has gone (ended, killed, the machine slept through its end) it starts one again and reloads the page, and
/// a busy older build is replaced once idle: the restart asks the CLI again before stopping anything, since another
/// window may have started a task in between.
fn keep_server(app: AppHandle) {
    if app.state::<Shell>().keeping.swap(true, Ordering::SeqCst) { return; }
    thread::spawn(move || {
        let mut misses = 0;
        loop {
            thread::sleep(Duration::from_secs(60));
            let shell = app.state::<Shell>();
            let (Some(address), Some(_)) = (shell.address(), main_window(&app)) else { continue };
            let ping = http::call(&address, "/api/ping", None, Duration::from_secs(5)).ok();
            let (left, replace) = fhcore::updates::heartbeat(misses, ping.as_ref(), shell.stale.load(Ordering::SeqCst));
            misses = left;
            if replace {
                let _ = restart(&app, false);          // tried again in a minute
            }
        }
    });
}

pub fn restart(app: &AppHandle, stop: bool) -> Reply<()> {
    let shell = app.state::<Shell>();
    let _guard = match shell.restarting.try_lock() {
        Ok(guard) => guard,
        Err(_) => { drop(shell.restarting.lock()); return Ok(()); }   // one that was running has finished
    };
    let win = main_window(app);
    let hash = win.as_ref().and_then(|w| w.url().ok()).map(|url| fhcore::fragment(url.as_str()))
        .unwrap_or_else(|| shell.state().get("session").and_then(Value::as_str).unwrap_or("").to_string());
    if let Some(win) = &win {
        let _ = win.eval("try { keepDraft(); saveDrafts(); document.body.inert = true; \
                          notice('Reconnecting to the local service…'); window.freehandStorage?.flush(); } catch {}");
        thread::sleep(Duration::from_millis(200));
    }
    let result = (|| {
        if let (true, Some(address)) = (stop, shell.address()) {
            http::call(&address, "/api/shutdown", Some(&json!({})), Duration::from_secs(10))?;
            thread::sleep(Duration::from_millis(750));
        }
        let (address, stale) = start(app, &shell)?;
        shell.stale.store(stale, Ordering::SeqCst);
        if stale && shell.address().as_deref() == Some(address.as_str()) {
            // it became busy again: leave its page and stream in place
            if let Some(win) = &win { let _ = win.eval(format!("document.body.inert = false; {STALE_NOTICE}")); }
            return Ok(());
        }
        shell.set_address(&address);
        replay_recovery(&shell, &address)?;
        if let Some(win) = &win {
            let url = shell.page_url(&address) + &hash;
            win.navigate(url.parse().map_err(|_| "Invalid page address".to_string())?).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Some(win) = &win {
        let _ = win.eval("document.body.inert = false");
    }
    result
}

// ---- the page's bridge (ui/bridge.js) --------------------------------------------------------------------------- //

fn pick_folder_dialog(app: &AppHandle) -> Option<String> {
    let mut dialog = app.dialog().file();
    if let Some(win) = main_window(app) { dialog = dialog.set_parent(&win); }
    let folder = dialog.blocking_pick_folder()?.into_path().ok()?.to_string_lossy().into_owned();
    let shell = app.state::<Shell>();
    let folder = for_service(&shell, &folder);
    shell.remember("folder", json!(folder));
    Some(folder)
}

pub fn open_folder(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        if let Some(folder) = pick_folder_dialog(&app) { tell(&app, "folder", json!(folder)); }
    });
}

#[tauri::command]
async fn pick_folder(app: AppHandle, webview: Webview) -> Reply<Option<String>> {
    trusted(&webview, &app.state::<Shell>())?;
    tauri::async_runtime::spawn_blocking(move || pick_folder_dialog(&app)).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn last_folder(webview: Webview, shell: tauri::State<Shell>) -> Reply<Option<String>> {
    trusted(&webview, &shell)?;
    Ok(state::selected_folder(&shell.state()))
}

#[tauri::command]
fn remember_folder(webview: Webview, shell: tauri::State<Shell>, folder: Value) -> Reply<()> {
    trusted(&webview, &shell)?;
    if state::rememberable(&folder) { shell.remember("folder", folder); }
    Ok(())
}

#[tauri::command]
fn remember_session(webview: Webview, shell: tauri::State<Shell>, hash: String) -> Reply<()> {
    trusted(&webview, &shell)?;
    if hash.len() < 500 && (hash.is_empty() || hash.starts_with('#')) { shell.remember("session", json!(hash)); }
    Ok(())
}

#[tauri::command]
fn set_shortcuts(app: AppHandle, webview: Webview, shell: tauri::State<Shell>, keys: Value) -> Reply<()> {
    trusted(&webview, &shell)?;
    shortcuts::validate(&keys)?;
    shell.remember("shortcuts", keys);
    let menu = menu::build(&app).map_err(|e| e.to_string())?;
    app.set_menu(menu).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn save_as(app: AppHandle, webview: Webview, name: String) -> Reply<Option<String>> {
    trusted(&webview, &app.state::<Shell>())?;
    let name = Path::new(&name).file_name().map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty()).unwrap_or_else(|| "artifact".into());
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_file_name(name);
        if let Some(win) = main_window(&app) { dialog = dialog.set_parent(&win); }
        let path = dialog.blocking_save_file().and_then(|path| path.into_path().ok())?;
        Some(for_service(&app.state::<Shell>(), &path.to_string_lossy()))
    }).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn restart_service(app: AppHandle, webview: Webview) -> Reply<Value> {
    trusted(&webview, &app.state::<Shell>())?;
    tauri::async_runtime::spawn_blocking(move || restart(&app, true)).await.map_err(|e| e.to_string())??;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
async fn check_updates(app: AppHandle, webview: Webview) -> Reply<Value> {
    trusted(&webview, &app.state::<Shell>())?;
    Ok(json!({ "message": updates::check(&app).await }))
}

#[tauri::command]
fn save_ui_state(webview: Webview, shell: tauri::State<Shell>, changes: Map<String, Value>) -> Reply<()> {
    trusted(&webview, &shell)?;
    recovery::save(&shell.recovery_file(), &changes)
}

#[tauri::command]
fn ack_ui_state(webview: Webview, shell: tauri::State<Shell>, changes: Map<String, Value>) -> Reply<()> {
    trusted(&webview, &shell)?;
    recovery::ack(&shell.recovery_file(), &changes)
}

/// A turn ended while the person was looking elsewhere: a count on the Dock icon, the taskbar entry elsewhere.
#[tauri::command]
fn attention(app: AppHandle, webview: Webview, shell: tauri::State<Shell>) -> Reply<()> {
    trusted(&webview, &shell)?;
    let Some(win) = main_window(&app) else { return Ok(()) };
    if win.is_focused().unwrap_or(false) { return Ok(()); }
    let mut unseen = shell.unseen.lock().unwrap();
    *unseen += 1;
    if cfg!(target_os = "macos") {
        let _ = win.set_badge_count(Some(*unseen as i64));
    } else {
        let _ = win.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    Ok(())
}

/// A notification of the page was clicked.
#[tauri::command]
fn focus_window(app: AppHandle, webview: Webview, shell: tauri::State<Shell>) -> Reply<()> {
    trusted(&webview, &shell)?;
    bring_forward(&app);
    Ok(())
}

/// A turn ended out of sight, with notifications on: Freehand's own card, which needs no signature.
#[tauri::command]
fn notify(app: AppHandle, webview: Webview, shell: tauri::State<Shell>, title: String, body: String, id: String,
          look: Value) -> Reply<()> {
    trusted(&webview, &shell)?;
    if main_window(&app).map(|w| w.is_focused().unwrap_or(false)).unwrap_or(true) { return Ok(()); }
    let cut = |text: &str, most: usize| text.chars().take(most).collect::<String>();
    let title = if title.is_empty() { "Freehand".to_string() } else { cut(&title, 200) };
    let lang = look.get("lang").and_then(Value::as_str).filter(|l| !l.is_empty()).unwrap_or("en");
    let flag = |key: &str| look.get(key).and_then(Value::as_bool).unwrap_or(false);
    shell.notices.show(&app, json!({ "title": title, "body": cut(&body, 500), "id": cut(&id, 200),
                                     "ok": flag("ok"), "dark": flag("dark"), "lang": cut(lang, 16) }));
    Ok(())
}

/// Asks the system for a thumbnail, never launches the file or a document application. Other types stay icons.
#[tauri::command]
async fn file_thumbnail(app: AppHandle, webview: Webview, path: String) -> Reply<String> {
    trusted(&webview, &app.state::<Shell>())?;
    if !fhcore::thumbnail::eligible(&path) { return Ok(String::new()); }
    tauri::async_runtime::spawn_blocking(move || thumbnail(Path::new(&path))).await.map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn thumbnail(file: &Path) -> String {
    use base64::Engine;
    let meta = match std::fs::metadata(file) { Ok(meta) => meta, Err(_) => return String::new() };
    if !meta.is_file() || meta.len() > fhcore::thumbnail::MAX_SIZE { return String::new(); }
    let out = std::env::temp_dir().join(format!("freehand-thumb-{}-{}", std::process::id(),
                                                 Instant::now().elapsed().as_nanos()));
    let _ = std::fs::create_dir_all(&out);
    let made = Command::new("/usr/bin/qlmanage").args(["-t", "-s", "320", "-o"]).arg(&out).arg(file)
        .stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    let png = file.file_name().map(|name| out.join(format!("{}.png", name.to_string_lossy())));
    let data = png.filter(|_| made).and_then(|png| std::fs::read(png).ok());
    let _ = std::fs::remove_dir_all(&out);
    data.map(|data| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(data)))
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
fn thumbnail(_file: &Path) -> String {
    String::new()                                       // unsupported platforms need no native work
}

/// The contents of a file from the last drop on the window, and of no other file.
#[tauri::command]
fn read_dropped(webview: Webview, shell: tauri::State<Shell>, path: String) -> Reply<tauri::ipc::Response> {
    trusted(&webview, &shell)?;
    let path = PathBuf::from(path);
    if !shell.dropped.lock().unwrap().contains(&path) { return Err("Not a dropped file".into()); }
    let size = std::fs::metadata(&path).map(|m| m.len()).map_err(|e| e.to_string())?;
    if size > IMAGE_LIMIT { return Err("Too large".into()); }
    std::fs::read(&path).map(tauri::ipc::Response::new).map_err(|e| e.to_string())
}

#[tauri::command]
fn start_dragging(app: AppHandle, webview: Webview, shell: tauri::State<Shell>) -> Reply<()> {
    trusted(&webview, &shell)?;
    if let Some(win) = main_window(&app) { let _ = win.start_dragging(); }
    Ok(())
}

#[tauri::command]
fn toggle_maximize(app: AppHandle, webview: Webview, shell: tauri::State<Shell>) -> Reply<()> {
    trusted(&webview, &shell)?;
    if let Some(win) = main_window(&app) {
        let _ = if win.is_maximized().unwrap_or(false) { win.unmaximize() } else { win.maximize() };
    }
    Ok(())
}

#[tauri::command]
fn smoke_report(app: AppHandle, webview: Webview, shell: tauri::State<Shell>, report: Value) -> Reply<()> {
    trusted(&webview, &shell)?;
    if !shell.smoke { return Err("Not a smoke check".into()); }
    println!("{report}");
    let passed = report["page"] == json!(true) && report["ready"] == json!(true) && report["bridge"] == "function";
    app.exit(if passed { 0 } else { 1 });
    Ok(())
}

// ---- the notice card (ui/notice.html) and the recovery window (ui/recovery.html) ------------------------------- //

#[tauri::command]
fn notice_resize(app: AppHandle, webview: Webview, shell: tauri::State<Shell>, height: f64) -> Reply<()> {
    from(&webview, "notice")?;
    shell.notices.reported(&app, height != 0.0);
    Ok(())
}

#[tauri::command]
fn notice_open(app: AppHandle, webview: Webview, id: String) -> Reply<()> {
    from(&webview, "notice")?;
    bring_forward(&app);
    if !id.is_empty() { tell(&app, "session", json!(id)); }
    Ok(())
}

#[tauri::command]
fn notice_cards(webview: Webview, shell: tauri::State<Shell>, rects: Vec<Map<String, Value>>) -> Reply<()> {
    from(&webview, "notice")?;
    let number = |rect: &Map<String, Value>, key: &str| rect.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    shell.notices.set_cards(rects.iter().take(8).map(|r| fhcore::notice::Rect {
        x: number(r, "x"), y: number(r, "y"), width: number(r, "width"), height: number(r, "height") }).collect());
    Ok(())
}

#[tauri::command]
fn recovery_details(webview: Webview, shell: tauri::State<Shell>) -> Reply<Value> {
    from(&webview, "recovery")?;
    Ok(json!({ "error": shell.error.lock().unwrap().clone(), "install": install_command(),
                "wsl": shell.wsl.load(Ordering::SeqCst) }))
}

#[tauri::command]
async fn recovery_choice(app: AppHandle, webview: Webview, action: String) -> Reply<()> {
    from(&webview, "recovery")?;
    let hide = || if let Some(win) = app.get_webview_window("recovery") { let _ = win.hide(); };
    match action.as_str() {
        "retry" => { hide(); launch(app.clone()); }
        "choose" => {
            let handle = app.clone();
            let chosen = tauri::async_runtime::spawn_blocking(move || {
                handle.dialog().file().set_title("Choose the freehand executable").blocking_pick_file()
                    .and_then(|path| path.into_path().ok())
            }).await.map_err(|e| e.to_string())?;
            if let Some(chosen) = chosen {
                app.state::<Shell>().remember("cli", json!(chosen.to_string_lossy()));
            }
            hide();
            launch(app.clone());
        }
        "data" => { let _ = app.opener().open_path(freehand_home(&app).to_string_lossy(), None::<&str>); }
        "quit" => app.exit(0),
        _ => return Err("Unknown action".into()),
    }
    Ok(())
}

// ---- the app ---------------------------------------------------------------------------------------------------- //

/// The Electron builds kept their state in another folder: carry it over once.
fn migrate_electron_state(app: &AppHandle, data: &Path) {
    let Ok(config) = app.path().config_dir() else { return };
    for name in ["state.json", "draft-recovery.json"] {
        let (old, new) = (config.join("Freehand").join(name), data.join(name));
        if old.is_file() && !new.exists() {
            let _ = std::fs::create_dir_all(data);
            let _ = std::fs::copy(&old, &new);
        }
    }
}

pub fn run() {
    let smoke = std::env::var("FREEHAND_DESKTOP_SMOKE").as_deref() == Ok("1");
    let mut builder = tauri::Builder::default();
    // A check of a build is an app of its own: with the app's lock it would hand over to the open app and quit
    // at once, reporting nothing, as if it had passed.
    if !smoke {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| bring_forward(app)));
    }
    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            pick_folder, set_shortcuts, save_as, restart_service, check_updates, save_ui_state, ack_ui_state,
            last_folder, remember_folder, attention, focus_window, notify, file_thumbnail, read_dropped,
            remember_session, start_dragging, toggle_maximize, smoke_report, notice_resize, notice_open,
            notice_cards, recovery_details, recovery_choice])
        .setup(move |app| {
            let handle = app.handle().clone();
            let data = if smoke {
                std::env::temp_dir().join(format!("freehand-smoke-{}", std::process::id()))
            } else {
                let data = app.path().app_data_dir()?;
                migrate_electron_state(&handle, &data);
                data
            };
            let from_source = tauri::is_dev();
            let shell = Shell {
                data, smoke, from_source, development: from_source || cfg!(feature = "development"),
                address: Mutex::new(None), allowed: Mutex::new(None), upstream: Arc::new(Mutex::new(String::new())),
                proxy: Mutex::new(None), bin: Mutex::new(None), unseen: Mutex::new(0), restarting: Mutex::new(()),
                keeping: AtomicBool::new(false), stale: AtomicBool::new(false), shown: AtomicBool::new(false),
                reported: AtomicBool::new(false),
                dropped: Mutex::new(Vec::new()), error: Mutex::new(String::new()), zoom: Mutex::new(1.0),
                wsl: AtomicBool::new(false), keeper: Mutex::new(None),
                notices: Notices::default(), updates: updates::Updates::default(),
            };
            // Run from source, the window reads UI files from this checkout, including when the background
            // service is busy and still running an older build.
            let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/freehand/web");
            if from_source && web.join("index.html").is_file() {
                *shell.proxy.lock().unwrap() = fhcore::devproxy::start(web, shell.upstream.clone()).ok();
            }
            app.manage(shell);
            app.set_menu(menu::build(&handle)?)?;
            app.on_menu_event(menu::on_event);
            launch(handle);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Freehand could not start");
    // The server and its running turns carry on when the app quits.
    app.run(|_, event| { let _: &RunEvent = &event; });
}
