//! AIWAH: Tauri commands for the floating button, auto-record settings and
//! per-platform meeting folders.

use serde::Serialize;
use tauri::{AppHandle, Runtime};

use super::meta::{self, MeetingMeta, MEETING_TYPES};
use super::mic::{self, MicUser};
use super::platform::{self, DetectedCall};
use super::settings::{self, AutoRecSettings};
use super::watcher::{self, FloatingState};
use crate::state::AppState;

#[tauri::command]
pub async fn autorec_get_floating_state() -> Result<FloatingState, String> {
    Ok(watcher::floating_state())
}

/// `action`: "record" | "dismiss" | "stop" | "open"
/// AIWAH: state for the recording indicator windows.
#[tauri::command]
pub async fn autorec_pill_state() -> Result<super::pill::PillState, String> {
    Ok(super::pill::state())
}

#[tauri::command]
pub async fn autorec_floating_action<R: Runtime>(app: AppHandle<R>, action: String) -> Result<(), String> {
    watcher::floating_action(&app, &action).await
}

/// The floating page asks for its own size (logical pixels) when its content changes.
#[tauri::command]
pub async fn autorec_floating_resize<R: Runtime>(app: AppHandle<R>, width: f64, height: f64) -> Result<(), String> {
    watcher::resize_floating(&app, width, height);
    Ok(())
}

#[tauri::command]
pub async fn autorec_get_settings(state: tauri::State<'_, AppState>) -> Result<AutoRecSettings, String> {
    Ok(settings::load(state.db_manager.pool()).await)
}

#[tauri::command]
pub async fn autorec_save_settings<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    mut settings: AutoRecSettings,
) -> Result<AutoRecSettings, String> {
    // One-time switches are set by the app, never undone from the settings page.
    let stored = settings::load(state.db_manager.pool()).await;
    settings.login_start_default_applied |= stored.login_start_default_applied;
    settings.gemma4_switch_done |= stored.gemma4_switch_done;
    settings.cohere_switch_done |= stored.cohere_switch_done;
    settings.indic_switch_done |= stored.indic_switch_done;
    // Changed only by `aiwah_set_auto_summary` (the switch in model settings).
    settings.auto_summary = stored.auto_summary;
    // Changed only by `hq_set_combine_recordings` (Settings → HQ Workshop).
    settings.combine_recordings = stored.combine_recordings;
    {
        use tauri_plugin_autostart::ManagerExt;
        let launcher = app.autolaunch();
        let enabled = launcher.is_enabled().unwrap_or(false);
        let result = match (settings.start_at_login, enabled) {
            (true, false) => launcher.enable(),
            (false, true) => launcher.disable(),
            _ => Ok(()),
        };
        result.map_err(|e| format!("Could not change start-at-login: {}", e))?;
    }
    settings::save(state.db_manager.pool(), &settings).await?;
    watcher::invalidate_calendar();
    Ok(settings)
}

#[tauri::command]
pub async fn autorec_list_meeting_meta(state: tauri::State<'_, AppState>) -> Result<Vec<MeetingMeta>, String> {
    meta::list_meta(state.db_manager.pool()).await
}

/// Move a meeting to another platform folder and/or change its type.
#[tauri::command]
pub async fn autorec_update_meeting_meta(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
    platform: Option<String>,
    meeting_type: Option<String>,
) -> Result<(), String> {
    meta::update_meta(state.db_manager.pool(), &meeting_id, platform, meeting_type).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingTypeOption {
    pub id: &'static str,
    pub label: &'static str,
}

#[tauri::command]
pub async fn autorec_meeting_types() -> Result<Vec<MeetingTypeOption>, String> {
    Ok(MEETING_TYPES.iter().map(|(id, label)| MeetingTypeOption { id, label }).collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectionReport {
    pub mic_users: Vec<MicUser>,
    pub detected: Option<DetectedCall>,
    pub per_app_supported: bool,
    /// Every app on the microphone as the watcher sees it, most likely call first.
    pub calls: Vec<DetectedCall>,
    /// What each browser on the microphone has open (tab titles other than Meet are not listed).
    pub browsers: Vec<platform::BrowserReport>,
}

/// "Test detection" in Settings: what the app sees right now.
#[tauri::command]
pub async fn autorec_detect_now() -> Result<DetectionReport, String> {
    let users = tokio::task::spawn_blocking(mic::active_mic_users).await.map_err(|e| e.to_string())?;
    let u = users.clone();
    let (calls, browsers) = tokio::task::spawn_blocking(move || {
        let browsers = u
            .iter()
            .filter_map(|m| m.exe_name.as_deref())
            .filter(|e| platform::is_browser_exe(e))
            .map(platform::browser_report)
            .collect::<Vec<_>>();
        (platform::detect_calls(&u), browsers)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(DetectionReport {
        mic_users: users,
        detected: calls.first().cloned(),
        per_app_supported: cfg!(target_os = "windows"),
        calls,
        browsers,
    })
}

/// Open an https link (a meeting link) in the default browser.
#[tauri::command]
pub async fn aiwah_open_url(url: String) -> Result<(), String> {
    let parsed = url::Url::parse(url.trim()).map_err(|_| "That link is not valid".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Only https links can be opened".to_string());
    }
    open::that(parsed.as_str()).map_err(|e| format!("Could not open the link: {}", e))
}

/// Re-read Google Calendar on the next watcher tick (after connecting or disconnecting).
#[tauri::command]
pub async fn autorec_refresh_calendar() -> Result<(), String> {
    watcher::invalidate_calendar();
    Ok(())
}

/// Speaker names for one meeting's transcript: `sides` maps transcript line id -> "me" | "them".
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSpeakers {
    pub names: super::speakers::SpeakerNames,
    pub sides: std::collections::HashMap<String, String>,
}

#[tauri::command]
pub async fn aiwah_transcript_speakers(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
) -> Result<TranscriptSpeakers, String> {
    let pool = state.db_manager.pool();
    let sides = super::speakers::sides_for_meeting(pool, &meeting_id)
        .await
        .into_iter()
        .map(|(id, side)| (id, side.as_str().to_string()))
        .collect();
    let names = super::speakers::resolve_names(pool, &meeting_id).await;
    Ok(TranscriptSpeakers { names, sides })
}

/// "Join & record" on a calendar event inside the app: records with its title and guests.
#[tauri::command]
pub async fn autorec_record_event<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    event_id: String,
) -> Result<(), String> {
    watcher::record_event(&app, state.db_manager.pool(), &event_id).await
}

/// After-call transcription of a just-saved meeting (the meeting page follows it, then loads
/// the transcript and the summary). A failure from an earlier session is remembered.
#[tauri::command]
pub async fn aiwah_routing_state(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
) -> Result<Option<super::router::RoutingState>, String> {
    Ok(super::router::state_for(state.db_manager.pool(), &meeting_id).await)
}

/// Language and engine of a meeting's transcript, e.g. ("ml", "sarvam").
#[tauri::command]
pub async fn aiwah_meeting_language(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
) -> Result<(Option<String>, Option<String>), String> {
    Ok(super::router::meeting_language(state.db_manager.pool(), &meeting_id).await)
}

/// Transcribe a meeting's saved audio again after a failure; then summary and HQ sync follow.
#[tauri::command]
pub async fn aiwah_retry_transcription<R: Runtime>(app: AppHandle<R>, meeting_id: String) -> Result<(), String> {
    crate::hq::retry_transcription(&app, &meeting_id);
    Ok(())
}

/// The "auto summary" switch lives in the page's local storage; the app needs it too, to decide
/// whether to write the summary on its own after a call.
#[tauri::command]
pub async fn aiwah_set_auto_summary(state: tauri::State<'_, AppState>, enabled: bool) -> Result<(), String> {
    let pool = state.db_manager.pool();
    let mut s = settings::load(pool).await;
    if s.auto_summary != enabled {
        s.auto_summary = enabled;
        settings::save(pool, &s).await?;
    }
    Ok(())
}

/// Sarvam usage per compiled-in key (Sarvam has no usage API, so this is counted locally).
#[tauri::command]
pub async fn aiwah_sarvam_usage(state: tauri::State<'_, AppState>) -> Result<crate::speech_models::sarvam_usage::UsageReport, String> {
    Ok(crate::speech_models::sarvam_usage::report(state.db_manager.pool(), crate::speech_models::sarvam::KeyPool::global()).await)
}

// ── Language-detection model (the only model Indian-language meetings need on this device) ──
// The command names keep the old "pack" wording so the frontend contract stays the same.

static INDIC_DOWNLOAD: std::sync::Mutex<Option<tokio_util::sync::CancellationToken>> = std::sync::Mutex::new(None);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndicPackStatus {
    pub installed: bool,
    pub bytes_on_disk: u64,
    pub download_bytes: u64,
    pub downloading: bool,
    /// Sarvam keys are compiled into this build.
    pub transcription_ready: bool,
}

fn indic_status<R: Runtime>(app: &AppHandle<R>) -> IndicPackStatus {
    let lid = super::router::lid_pack_status(app);
    IndicPackStatus {
        installed: lid.installed,
        bytes_on_disk: lid.bytes_on_disk,
        download_bytes: lid.download_bytes,
        downloading: INDIC_DOWNLOAD.lock().map(|g| g.is_some()).unwrap_or(false),
        transcription_ready: !crate::speech_models::sarvam::KeyPool::global().is_empty(),
    }
}

#[tauri::command]
pub async fn indic_pack_status<R: Runtime>(app: AppHandle<R>) -> Result<IndicPackStatus, String> {
    Ok(indic_status(&app))
}

/// Download (or resume) the language-detection model. Progress: "indic-pack-progress" { downloaded, total } bytes.
#[tauri::command]
pub async fn indic_pack_download<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    use tauri::Emitter;
    super::require_signed_in(&app).await?;
    let token = {
        let mut g = INDIC_DOWNLOAD.lock().map_err(|_| "Download state is unavailable")?;
        if g.is_some() {
            return Err("The language model is already downloading.".into());
        }
        let t = tokio_util::sync::CancellationToken::new();
        *g = Some(t.clone());
        t
    };
    let total = super::router::lid_pack_status(&app).download_bytes;
    let last = std::sync::atomic::AtomicU64::new(0);
    let emit_progress = |downloaded: u64| {
        // At most one event per ~2 MB so the UI is not flooded.
        let prev = last.load(std::sync::atomic::Ordering::Relaxed);
        if downloaded == total || downloaded < prev || downloaded - prev >= 2 * 1024 * 1024 {
            last.store(downloaded, std::sync::atomic::Ordering::Relaxed);
            let _ = app.emit("indic-pack-progress", serde_json::json!({ "downloaded": downloaded, "total": total }));
        }
    };
    let result = super::router::download_lid_model(&app, &token, emit_progress).await;
    if let Ok(mut g) = INDIC_DOWNLOAD.lock() {
        *g = None;
    }
    result
}

#[tauri::command]
pub async fn indic_pack_cancel() -> Result<(), String> {
    if let Ok(g) = INDIC_DOWNLOAD.lock() {
        if let Some(t) = g.as_ref() {
            t.cancel();
        }
    }
    Ok(())
}

/// Remove the language-detection model (kept if the user's Whisper models include it).
#[tauri::command]
pub async fn indic_pack_delete<R: Runtime>(app: AppHandle<R>) -> Result<IndicPackStatus, String> {
    if INDIC_DOWNLOAD.lock().map(|g| g.is_some()).unwrap_or(false) {
        return Err("Cancel the download first.".into());
    }
    super::router::delete_lid_model(&app);
    Ok(indic_status(&app))
}

#[tauri::command]
pub fn aiwah_update_state() -> super::update::UpdateState {
    super::update::state()
}

#[tauri::command]
pub async fn aiwah_update_check<R: Runtime>(app: AppHandle<R>) -> Result<super::update::UpdateState, String> {
    super::update::check(&app).await
}

#[tauri::command]
pub fn aiwah_update_install<R: Runtime>(app: AppHandle<R>) {
    super::update::install(&app)
}
