//! AIWAH: the recording indicator. While recording, every screen gets one small always-on-top
//! box (logo, pause/resume, stop). Each box can be dragged anywhere; its spot is remembered per
//! screen for the next recording. Windows are labelled `recpill-<n>`, one per monitor.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const PILL_PREFIX: &str = "recpill-";
pub const PILL_EVENT: &str = "aiwah-pill-state";
/// CSS size of the window (box plus a transparent margin for its shadow).
const WIDTH: f64 = 148.0;
const HEIGHT: f64 = 60.0;
const POSITIONS_FILE: &str = "recording-pill.json";

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PillState {
    pub recording: bool,
    pub paused: bool,
    pub started_at: Option<DateTime<Utc>>,
}

static STATE: Mutex<Option<PillState>> = Mutex::new(None);
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Monitor layout the boxes were last placed for; re-placed when it changes.
static LAYOUT: Mutex<String> = Mutex::new(String::new());
/// Window label -> monitor key it belongs to (for saving dragged positions).
static OWNERS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub fn state() -> PillState {
    STATE.lock().ok().and_then(|g| g.clone()).unwrap_or_default()
}

fn monitor_key(m: &tauri::Monitor) -> String {
    let (p, s) = (m.position(), m.size());
    format!("{}@{},{},{}x{}", m.name().cloned().unwrap_or_default(), p.x, p.y, s.width, s.height)
}

fn monitors<R: Runtime>(app: &AppHandle<R>) -> Vec<tauri::Monitor> {
    let probe = app
        .get_webview_window(super::watcher::FLOATING_LABEL)
        .or_else(|| app.get_webview_window("main"));
    let mut list = probe.and_then(|w| w.available_monitors().ok()).unwrap_or_default();
    list.sort_by_key(|m| (m.position().x, m.position().y));
    list
}

// ── Remembered positions ────────────────────────────────────────────────────────

fn positions_path<R: Runtime>(app: &AppHandle<R>) -> Option<std::path::PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join(POSITIONS_FILE))
}

#[derive(Serialize, Deserialize, Default)]
struct Positions(HashMap<String, (i32, i32)>);

fn load_positions<R: Runtime>(app: &AppHandle<R>) -> Positions {
    positions_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_position<R: Runtime>(app: &AppHandle<R>, key: &str, pos: (i32, i32)) {
    let mut all = load_positions(app);
    if all.0.get(key) == Some(&pos) {
        return;
    }
    all.0.insert(key.to_string(), pos);
    if let (Some(path), Ok(json)) = (positions_path(app), serde_json::to_string(&all)) {
        let _ = std::fs::write(path, json);
    }
}

/// True when (x, y) is on some screen (a saved spot on an unplugged monitor is ignored).
fn on_screen(monitors: &[tauri::Monitor], x: i32, y: i32) -> bool {
    monitors.iter().any(|m| {
        let (p, s) = (m.position(), m.size());
        x >= p.x && y >= p.y && x < p.x + s.width as i32 - 16 && y < p.y + s.height as i32 - 16
    })
}

// ── Windows ─────────────────────────────────────────────────────────────────────

fn create<R: Runtime>(app: &AppHandle<R>, label: &str) -> Option<WebviewWindow<R>> {
    if let Some(w) = app.get_webview_window(label) {
        return Some(w);
    }
    let built = WebviewWindowBuilder::new(app, label, WebviewUrl::App("recording-pill".into()))
        .title("Aiwah Minutes recording")
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        // The call app keeps keyboard focus; clicks and dragging still work.
        .focusable(false)
        .shadow(false)
        .visible(false)
        .build();
    match built {
        Ok(w) => {
            let handle = app.clone();
            let name = label.to_string();
            w.on_window_event(move |e| {
                if let tauri::WindowEvent::Moved(pos) = e {
                    let owner = OWNERS.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&name).cloned()));
                    if let Some(key) = owner {
                        save_position(&handle, &key, (pos.x, pos.y));
                    }
                }
            });
            Some(w)
        }
        Err(e) => {
            log::warn!("Could not create the recording indicator: {}", e);
            None
        }
    }
}

fn pill_windows<R: Runtime>(app: &AppHandle<R>) -> Vec<WebviewWindow<R>> {
    app.webview_windows()
        .into_iter()
        .filter(|(l, _)| l.starts_with(PILL_PREFIX))
        .map(|(_, w)| w)
        .collect()
}

/// One box per monitor, each at its remembered spot or the top-right corner.
fn place_all<R: Runtime>(app: &AppHandle<R>, monitors: &[tauri::Monitor]) {
    let saved = load_positions(app);
    let owners: HashMap<String, String> =
        monitors.iter().enumerate().map(|(i, m)| (format!("{}{}", PILL_PREFIX, i), monitor_key(m))).collect();
    if let Ok(mut g) = OWNERS.lock() {
        *g = Some(owners.clone());
    }
    for (i, m) in monitors.iter().enumerate() {
        let label = format!("{}{}", PILL_PREFIX, i);
        let Some(w) = create(app, &label) else { continue };
        let key = monitor_key(m);
        let scale = m.scale_factor();
        let (pw, margin) = ((WIDTH * scale).round() as i32, (12.0 * scale) as i32);
        let top = if cfg!(target_os = "macos") { (34.0 * scale) as i32 } else { margin };
        let (x, y) = match saved.0.get(&key) {
            Some(&(x, y)) if on_screen(monitors, x, y) => (x, y),
            _ => (m.position().x + m.size().width as i32 - pw - margin, m.position().y + top),
        };
        let _ = w.set_position(PhysicalPosition::new(x, y));
    }
    // Screens that went away: hide their boxes, never close them. `pin_window` has changed the
    // window's class, and closing such a window throws an Objective-C exception that quits the app.
    for w in pill_windows(app) {
        if !owners.contains_key(w.label()) {
            let _ = w.hide();
        }
    }
}

/// Show (recording) or hide the boxes and tell them the state. Called every watcher tick.
pub fn sync<R: Runtime>(app: &AppHandle<R>, want: PillState) {
    let changed = match STATE.lock() {
        Ok(mut g) => {
            let changed = g.as_ref() != Some(&want);
            *g = Some(want.clone());
            changed
        }
        Err(_) => true,
    };
    if changed {
        let _ = app.emit(PILL_EVENT, &want);
    }

    if !want.recording {
        if SHOWN.swap(false, Ordering::SeqCst) {
            for w in pill_windows(app) {
                let _ = w.hide();
            }
        }
        return;
    }

    let monitors = monitors(app);
    // Lid closed with no other screen: nowhere to draw, so leave the boxes as they are.
    if monitors.is_empty() {
        return;
    }
    let layout = monitors.iter().map(monitor_key).collect::<Vec<_>>().join(";");
    let relayout = LAYOUT.lock().map(|g| *g != layout).unwrap_or(true);
    if !SHOWN.load(Ordering::SeqCst) || relayout {
        // Placed when they appear or screens change, never while the user may be dragging.
        place_all(app, &monitors);
        if let Ok(mut g) = LAYOUT.lock() {
            *g = layout;
        }
    }
    // Only the screens that are here now; a box kept for an unplugged screen stays hidden.
    let owners = OWNERS.lock().ok().and_then(|g| g.clone()).unwrap_or_default();
    for w in pill_windows(app).into_iter().filter(|w| owners.contains_key(w.label())) {
        let _ = w.set_always_on_top(true);
        if !SHOWN.load(Ordering::SeqCst) || relayout {
            let _ = w.show();
        }
        super::watcher::pin_window(&w);
    }
    SHOWN.store(true, Ordering::SeqCst);
}
