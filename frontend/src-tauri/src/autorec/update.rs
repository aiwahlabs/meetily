//! AIWAH: in-app updates. Builds of `main` are published to our own server (never GitHub releases:
//! the app carries API keys). The app asks that server, shows the new version in the sidebar, the
//! tray menu and one pop-up, and installs it when asked. It never restarts during a recording or
//! while a call is still being transcribed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_updater::{Updater, UpdaterExt};

/// Read access to the update server, compiled in by CI. Builds without it never check.
const TOKEN: Option<&str> = option_env!("AIWAH_UPDATE_TOKEN");
const EVENT: &str = "aiwah-update";
const FIRST_CHECK: Duration = Duration::from_secs(20);
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);
const BUSY_POLL: Duration = Duration::from_secs(5);
/// After a recording or transcription ends, stay idle for this many polls before restarting, so
/// the meeting is saved first.
const IDLE_POLLS: u32 = 3;
/// Remembers which version already had its pop-up.
const ANNOUNCED_FILE: &str = "update-announced.txt";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// The newer version on the server, if any.
    pub version: Option<String>,
    /// "idle" | "downloading" | "waiting" | "installing" | "failed"
    pub phase: String,
    /// False for builds without an update server (local builds).
    pub enabled: bool,
}

static STATE: Mutex<Option<(Option<String>, &'static str)>> = Mutex::new(None);
static INSTALLING: AtomicBool = AtomicBool::new(false);

/// Only Macs get updates for now: the server publishes no Windows build.
fn token() -> Option<&'static str> {
    TOKEN.filter(|t| cfg!(target_os = "macos") && !t.trim().is_empty())
}

pub fn state() -> UpdateState {
    let (version, phase) = STATE.lock().ok().and_then(|g| g.clone()).unwrap_or((None, "idle"));
    UpdateState { version, phase: phase.to_string(), enabled: token().is_some() }
}

pub fn available() -> Option<String> {
    state().version
}

fn change<R: Runtime>(app: &AppHandle<R>, edit: impl FnOnce(&mut (Option<String>, &'static str))) {
    let changed = match STATE.lock() {
        Ok(mut g) => {
            let current = g.get_or_insert((None, "idle"));
            let before = current.clone();
            edit(current);
            before != *current
        }
        Err(_) => false,
    };
    if changed {
        let _ = app.emit(EVENT, state());
        crate::tray::update_tray_menu(app);
    }
}

fn updater<R: Runtime>(app: &AppHandle<R>, token: &str) -> Result<Updater, String> {
    app.updater_builder()
        .header("Authorization", format!("Bearer {}", token))
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())
}

/// Ask the server now.
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> Result<UpdateState, String> {
    let Some(token) = token() else { return Ok(state()) };
    if INSTALLING.load(Ordering::SeqCst) {
        return Ok(state());
    }
    let found = updater(app, token)?.check().await.map_err(|e| e.to_string())?;
    let version = found.map(|u| u.version);
    change(app, |s| *s = (version.clone(), "idle"));
    if let Some(v) = version {
        announce(app, &v);
    }
    Ok(state())
}

/// One pop-up per version. If the pop-up window is busy, the next check tries again.
fn announce<R: Runtime>(app: &AppHandle<R>, version: &str) {
    let Ok(dir) = app.path().app_data_dir() else { return };
    let file = dir.join(ANNOUNCED_FILE);
    if std::fs::read_to_string(&file).map(|v| v.trim() == version).unwrap_or(false) {
        return;
    }
    if super::watcher::show_update(app, version) {
        if let Err(e) = std::fs::write(&file, version) {
            log::warn!("Could not remember the update pop-up: {}", e);
        }
    }
}

/// Check shortly after start, then every half hour.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    if token().is_none() {
        log::info!("Updates are off in this build (no update server)");
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if let Err(e) = check(&app).await {
                log::warn!("Update check failed: {}", e);
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Download the new version and restart into it once nothing is being recorded or transcribed.
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = download_and_restart(&app).await {
            log::error!("Update failed: {}", e);
            change(&app, |s| s.1 = "failed");
        }
        INSTALLING.store(false, Ordering::SeqCst);
    });
}

async fn busy() -> bool {
    crate::audio::recording_commands::is_recording().await || super::router::busy()
}

async fn download_and_restart<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let token = token().ok_or("Updates are off in this build")?;
    change(app, |s| s.1 = "downloading");
    let update = updater(app, token)?
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("There is no newer version")?;
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;

    if busy().await {
        change(app, |s| s.1 = "waiting");
        let mut idle = 0;
        while idle < IDLE_POLLS {
            tokio::time::sleep(BUSY_POLL).await;
            idle = if busy().await { 0 } else { idle + 1 };
        }
    }

    change(app, |s| s.1 = "installing");
    update.install(bytes).map_err(|e| e.to_string())?;
    log::info!("Update installed; restarting");
    app.restart()
}
