//! The application menu. Its items ask the page to do what the page's own keys also do (shell::tell).
use crate::shell::{self, main_window, Shell};
use fhcore::shortcuts::accelerator;
use freehand_desktop_core as fhcore;
use serde_json::{json, Value};
use tauri::menu::{AboutMetadata, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, Wry};

const PANELS: [(&str, &str, &str); 5] = [("files", "Files", "Alt+1"), ("git", "Git", "Alt+2"),
    ("terminal", "Terminal", "Alt+3"), ("tasks", "Inbox", "Alt+4"), ("health", "Service Health", "Alt+5")];

pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let shell = app.state::<Shell>();
    let saved = shell.state();
    let keys = saved.get("shortcuts");
    let item = |id: &str, label: &str, keys: Option<String>| MenuItem::with_id(app, id, label, true, keys);
    let key = |name: &str, fallback: &str| Some(accelerator(keys, name, fallback));
    let fixed = |value: &str| Some(value.to_string());
    let mac = cfg!(target_os = "macos");
    let settings = item("settings", "Settings…", key("settings", "Mod+,"))?;
    let separator = || PredefinedMenuItem::separator(app);
    let menu = Menu::new(app)?;

    if mac {
        let about = AboutMetadata { name: Some("Freehand".into()), version: Some(app.package_info().version
            .to_string()), ..Default::default() };
        menu.append(&Submenu::with_items(app, "Freehand", true, &[
            &PredefinedMenuItem::about(app, Some("About Freehand"), Some(about))?, &separator()?, &settings,
            &separator()?, &PredefinedMenuItem::hide(app, None)?, &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?, &separator()?, &PredefinedMenuItem::quit(app, None)?,
        ])?)?;
    }
    let file = Submenu::with_items(app, "File", true, &[
        &item("new", "New Session", key("new", "Mod+N"))?,
        &item("open-folder", "Open Folder…", fixed("CmdOrCtrl+O"))?,
        &item("find", "Go Anywhere…", key("switcher", "Mod+K"))?,
    ])?;
    if !mac {
        file.append_items(&[&separator()?, &settings, &separator()?, &item("quit", "Quit", fixed("CmdOrCtrl+Q"))?])?;
    }
    menu.append(&file)?;
    // the window has no find of its own: the page's looks through the conversation, folded work included
    menu.append(&Submenu::with_items(app, "Edit", true, &[
        &PredefinedMenuItem::undo(app, None)?, &PredefinedMenuItem::redo(app, None)?, &separator()?,
        &PredefinedMenuItem::cut(app, None)?, &PredefinedMenuItem::copy(app, None)?,
        &PredefinedMenuItem::paste(app, None)?, &PredefinedMenuItem::select_all(app, None)?, &separator()?,
        &item("findtext", "Find…", fixed("CmdOrCtrl+F"))?,
        &item("findnext", "Find Next", fixed("CmdOrCtrl+G"))?,
        &item("findprev", "Find Previous", fixed("CmdOrCtrl+Shift+G"))?,
    ])?)?;
    let view = Submenu::new(app, "View", true)?;
    for (name, label, fallback) in PANELS {
        view.append(&item(&format!("panel:{name}"), label, key(name, fallback))?)?;
    }
    view.append_items(&[
        &separator()?, &item("sidebar", "Toggle Sidebar", key("sidebar", "Mod+B"))?, &separator()?,
        &item("reload", "Reload", fixed("CmdOrCtrl+R"))?,
        &item("devtools", "Toggle Developer Tools", fixed(if mac { "Alt+Cmd+I" } else { "Ctrl+Shift+I" }))?,
        &separator()?,
        &item("zoom-reset", "Actual Size", fixed("CmdOrCtrl+0"))?,
        &item("zoom-in", "Zoom In", fixed("CmdOrCtrl+="))?,
        &item("zoom-out", "Zoom Out", fixed("CmdOrCtrl+-"))?, &separator()?,
        &item("fullscreen", "Toggle Full Screen", fixed(if mac { "Ctrl+Cmd+F" } else { "F11" }))?,
    ])?;
    menu.append(&view)?;
    menu.append(&Submenu::with_items(app, "Window", true, &[
        &item("minimize", "Minimize", fixed("CmdOrCtrl+M"))?, &item("zoom", "Zoom", None)?, &separator()?,
        &item("close", "Close Window", fixed("CmdOrCtrl+W"))?,
    ])?)?;
    menu.append(&Submenu::with_items(app, "Help", true, &[
        &item("panel:health", "Service Health & Recovery", None)?,
        &item("updates", "Check for Updates…", None)?,
    ])?)?;
    Ok(menu)
}

pub fn on_event(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref();
    let win = main_window(app);
    let shell = app.state::<Shell>();
    if let Some(panel) = id.strip_prefix("panel:") {
        shell::tell(app, "workbench", json!(panel));
        return;
    }
    let zoom = |change: Option<f64>| if let Some(win) = &win {
        let mut level = shell.zoom.lock().unwrap();
        *level = change.map(|by| (*level + by).clamp(0.5, 3.0)).unwrap_or(1.0);
        let _ = win.set_zoom(*level);
    };
    match id {
        "new" | "settings" | "find" | "findtext" | "findnext" | "findprev" | "sidebar" => {
            shell::tell(app, id, Value::Null)
        }
        "open-folder" => shell::open_folder(app),
        "quit" => app.exit(0),
        "reload" => if let Some(win) = &win { let _ = win.eval("location.reload()"); },
        "devtools" => if let Some(win) = &win {
            if win.is_devtools_open() { win.close_devtools() } else { win.open_devtools() }
        },
        "zoom-reset" => zoom(None),
        "zoom-in" => zoom(Some(0.1)),
        "zoom-out" => zoom(Some(-0.1)),
        "fullscreen" => if let Some(win) = &win {
            let _ = win.set_fullscreen(!win.is_fullscreen().unwrap_or(false));
        },
        "minimize" => if let Some(win) = &win { let _ = win.minimize(); },
        "zoom" => if let Some(win) = &win {
            let _ = if win.is_maximized().unwrap_or(false) { win.unmaximize() } else { win.maximize() };
        },
        "close" => if let Some(win) = &win { let _ = win.close(); },
        "updates" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let message = crate::updates::check(&app).await;
                crate::updates::tell_result(&app, &message);
            });
        }
        _ => {}
    }
}
