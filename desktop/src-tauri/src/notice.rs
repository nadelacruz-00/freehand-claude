//! Freehand's own notice for a reply that finished out of sight: a small card in the top right corner, in the app's
//! look, that opens its session when clicked. macOS gives an app without an Apple team signature no notifications,
//! and the system's grey banner is the system's look; this needs neither. It never takes focus from what the person
//! is doing, and goes when they come back to the app.
use fhcore::notice::{corner, on_report, over_card, Rect, Step, HEIGHT, WIDTH};
use freehand_desktop_core as fhcore;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[derive(Default)]
pub struct Notices {
    ready: Mutex<bool>,
    waiting: Mutex<Vec<Value>>,                         // notices that came before the page could take them
    cards: Mutex<Vec<Rect>>,
    following: AtomicBool,
}

fn deliver(win: &WebviewWindow, note: &Value) {
    let _ = win.eval(format!("window.__freehandNoticeShell && window.__freehandNoticeShell.notice({note})"));
}

impl Notices {
    pub fn show(&self, app: &AppHandle, note: Value) {
        let Some(win) = self.open(app) else { return };
        if *self.ready.lock().unwrap() { deliver(&win, &note); } else { self.waiting.lock().unwrap().push(note); }
    }

    fn open(&self, app: &AppHandle) -> Option<WebviewWindow> {
        if let Some(win) = app.get_webview_window("notice") { return Some(win); }
        *self.ready.lock().unwrap() = false;
        let loaded = app.clone();
        let builder = WebviewWindowBuilder::new(app, "notice", WebviewUrl::App("notice.html".into()))
            .title("Freehand notice").inner_size(WIDTH, HEIGHT).visible(false).decorations(false)
            .transparent(true).background_color(tauri::window::Color(0, 0, 0, 0)).shadow(false).resizable(false)
            .minimizable(false).maximizable(false).skip_taskbar(true).focusable(false).focused(false)
            .always_on_top(true).visible_on_all_workspaces(true).accept_first_mouse(true)
            .on_page_load(move |win, payload| {
                if payload.event() != PageLoadEvent::Finished { return; }
                let notices = &loaded.state::<crate::shell::Shell>().notices;
                *notices.ready.lock().unwrap() = true;
                for note in notices.waiting.lock().unwrap().drain(..) { deliver(&win, &note); }
            });
        builder.build().ok()
    }

    /// From the notice page: whether it has cards (it says none only once it has painted itself empty).
    pub fn reported(&self, app: &AppHandle, has_cards: bool) {
        let Some(win) = app.get_webview_window("notice") else { return };
        match on_report(has_cards, win.is_visible().unwrap_or(false)) {
            Step::Hide => { let _ = win.hide(); }
            Step::Show => {
                place(app, &win);
                let _ = win.set_ignore_cursor_events(true);
                let _ = win.show();
                self.follow(app.clone());
            }
            Step::Stay => {}
        }
    }

    pub fn set_cards(&self, cards: Vec<Rect>) {
        *self.cards.lock().unwrap() = cards;
    }

    /// The person is back in the app: they see it there.
    pub fn clear(&self, app: &AppHandle) {
        if let Some(win) = app.get_webview_window("notice") {
            let _ = win.eval("window.__freehandNoticeShell && window.__freehandNoticeShell.clear()");
        }
    }

    // Over a card the pointer is the notice's (to hover, to click); anywhere else it passes through to what is under
    // the window. The system does not tell a window that ignores the pointer where it is, so it is looked at here.
    fn follow(&self, app: AppHandle) {
        if self.following.swap(true, Ordering::SeqCst) { return; }
        thread::spawn(move || {
            let mut over = false;
            loop {
                thread::sleep(Duration::from_millis(50));
                let notices = &app.state::<crate::shell::Shell>().notices;
                let Some(win) = app.get_webview_window("notice").filter(|w| w.is_visible().unwrap_or(false)) else {
                    break;
                };
                let (Ok(cursor), Ok(place), Ok(scale)) = (app.cursor_position(), win.outer_position(),
                                                           win.scale_factor()) else {
                    let _ = win.set_ignore_cursor_events(false);    // no pointer position here: the card takes it
                    break;
                };
                let now = over_card(&notices.cards.lock().unwrap(), (place.x as f64 / scale, place.y as f64 / scale),
                                    (cursor.x / scale, cursor.y / scale));
                if now != over {
                    over = now;
                    let _ = win.set_ignore_cursor_events(!over);
                }
            }
            app.state::<crate::shell::Shell>().notices.following.store(false, Ordering::SeqCst);
        });
    }
}

/// Only while hidden: on the screen the person is using.
fn place(app: &AppHandle, win: &WebviewWindow) {
    let monitor = app.cursor_position().ok().and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    let (scale, area) = (monitor.scale_factor(), monitor.work_area());
    let spot = corner(Rect { x: area.position.x as f64 / scale, y: area.position.y as f64 / scale,
                             width: area.size.width as f64 / scale, height: area.size.height as f64 / scale });
    let _ = win.set_size(LogicalSize::new(spot.width, spot.height));
    let _ = win.set_position(LogicalPosition::new(spot.x, spot.y));
}
