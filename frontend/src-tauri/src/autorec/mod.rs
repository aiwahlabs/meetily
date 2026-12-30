//! AIWAH: automatic call detection and recording (Aiwah Minutes fork).
//!
//! - `mic`: which apps are using the microphone right now.
//! - `platform`: map those apps (and browser windows) to a call platform.
//! - `browser_tabs`: a browser's open tabs (UI Automation), to find a Google Meet call tab.
//! - `calendar`: Google Calendar sign-in and upcoming events.
//! - `settings`: auto-record and privacy settings.
//! - `model_switch`: one-time move from built-in Qwen to Gemma 4 E2B.
//! - `speech_switch`: one-time move from Parakeet to Cohere Transcribe 2.0 nano.
//! - `meta`: per-meeting platform folder, meeting type and calendar event.
//! - `router`: after a meeting, transcribe it (Cohere, or Sarvam for Indian languages) and track progress.
//! - `indic_switch`: one-time deletion of the old IndicConformer model.
//! - `update`: in-app updates from our own server (check, pop-up, install when idle).
//! - `speakers`: label transcript lines as this device's user or the other side of the call.
//! - `pill`: the small recording indicator on every screen (pause / stop, draggable).
//! - `watcher`: ties the above together, drives the floating button and auto-record.

pub mod browser_tabs;
pub mod calendar;
pub mod commands;
pub mod indic_switch;
pub mod meta;
pub mod mic;
pub mod model_switch;
pub mod pill;
pub mod platform;
pub mod router;
pub mod secrets;
pub mod settings;
pub mod speakers;
pub mod speech_switch;
pub mod update;
pub mod watcher;

/// AIWAH: refuse work that must wait for the company Google sign-in (model downloads).
pub async fn require_signed_in<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<(), String> {
    use tauri::Manager;
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return Err("Aiwah Minutes is still starting. Try again in a moment.".to_string());
    };
    if calendar::is_signed_in(state.db_manager.pool()).await {
        Ok(())
    } else {
        Err(format!("Sign in with your @{} Google account first.", calendar::ALLOWED_DOMAIN))
    }
}
