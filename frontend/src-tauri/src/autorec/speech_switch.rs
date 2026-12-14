//! AIWAH: move installs that transcribe live with Parakeet to Cohere Transcribe 2.0 nano,
//! download it in the background, then delete the Parakeet files.
//!
//! Parakeet stays selected until Cohere is on disk, so recording keeps working during the
//! download. Retried on the next start if the download did not finish.

use sqlx::SqlitePool;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use super::settings;
use crate::database::repositories::setting::SettingsRepository;
use crate::speech_models::{cohere, commands as speech};

const PARAKEET: &str = "parakeet";

/// Run once per start, after the database is ready.
pub async fn run<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool) {
    if settings::load(pool).await.cohere_switch_done {
        return;
    }
    let cfg = match SettingsRepository::get_transcript_config(pool).await {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Could not read the transcription settings: {}", e);
            return;
        }
    };
    // Anyone on Whisper (or another engine) keeps their choice.
    let provider = cfg.map(|c| c.provider).unwrap_or_default();
    let on_parakeet = provider == PARAKEET;
    if !on_parakeet && provider != cohere::PROVIDER {
        mark_done(pool).await;
        return;
    }
    let Ok(data) = app.path().app_data_dir() else { return };
    let parakeet_dir = data.join("models").join(PARAKEET);
    if !on_parakeet && cohere::installed(&data) {
        remove_parakeet(&parakeet_dir).await; // Cohere was chosen at setup or on an earlier start
        mark_done(pool).await;
        return;
    }
    // Onboarding saves Cohere itself; only set-up installs are moved here.
    if !crate::onboarding::load_onboarding_status(app).await.map(|o| o.completed).unwrap_or(false) {
        return;
    }

    if !cohere::installed(&data) {
        // Nothing to keep working: show Cohere (and its download state) right away.
        if on_parakeet && !dir_has_files(&parakeet_dir) {
            switch_config(app, pool).await;
        }
        log::info!("Downloading the Cohere English model in the background");
        if let Err(e) = speech::download(app).await {
            log::warn!("Cohere download did not finish (retried next start): {}", e);
            return;
        }
        if !cohere::installed(&data) {
            return; // cancelled
        }
    }

    // A recording may be using Parakeet right now.
    while crate::audio::recording_commands::is_recording().await {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
    if on_parakeet {
        switch_config(app, pool).await;
    }
    remove_parakeet(&parakeet_dir).await;
    mark_done(pool).await;
}

async fn switch_config<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool) {
    let (provider, model) = (crate::config::DEFAULT_TRANSCRIPT_PROVIDER, crate::config::DEFAULT_TRANSCRIPT_MODEL);
    match SettingsRepository::save_transcript_config(pool, provider, model).await {
        Ok(()) => {
            log::info!("Live transcription switched from Parakeet to Cohere");
            let _ = app.emit("transcript-config-updated", serde_json::json!({ "provider": provider, "model": model }));
        }
        Err(e) => log::warn!("Could not switch live transcription to Cohere: {}", e),
    }
}

fn dir_has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

async fn remove_parakeet(dir: &Path) {
    if !dir.exists() {
        return;
    }
    let _lifecycle = crate::audio::common::acquire_engine_lifecycle_lock().await;
    let engine = {
        let guard = crate::parakeet_engine::commands::PARAKEET_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().cloned()
    };
    if let Some(e) = engine {
        e.unload_model().await;
    }
    match std::fs::remove_dir_all(dir) {
        Ok(()) => log::info!("Deleted the old Parakeet model"),
        Err(e) => log::warn!("Could not delete {}: {}", dir.display(), e),
    }
}

async fn mark_done(pool: &SqlitePool) {
    // Reload so a switch saved meanwhile (Gemma) is kept.
    let mut s = settings::load(pool).await;
    s.cohere_switch_done = true;
    if let Err(e) = settings::save(pool, &s).await {
        log::warn!("{}", e);
    }
}
