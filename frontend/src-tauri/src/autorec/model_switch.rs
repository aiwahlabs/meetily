//! AIWAH: move installs that use a built-in Qwen model to Gemma 4 E2B (summaries and
//! translation), download it in the background, then delete the Qwen files.

use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use super::settings;
use crate::database::repositories::setting::SettingsRepository;
use crate::summary::summary_engine::commands::{init_model_manager, ModelManagerState};
use crate::summary::summary_engine::model_manager::ModelManager;
use crate::summary::summary_engine::models::GEMMA4_E2B;

const BUILTIN: &str = "builtin-ai";
const OLD_MODELS: &[&str] = &["qwen3.5:2b", "qwen3.5:4b"];

/// Run once per start, after the database is ready.
pub async fn run<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool) {
    let mut s = settings::load(pool).await;
    let Ok(Some(cfg)) = SettingsRepository::get_model_config(pool).await else { return };

    if !s.gemma4_switch_done {
        if cfg.provider == BUILTIN && cfg.model != GEMMA4_E2B {
            if let Err(e) =
                SettingsRepository::save_model_config(pool, BUILTIN, GEMMA4_E2B, &cfg.whisper_model, cfg.ollama_endpoint.as_deref()).await
            {
                log::warn!("Could not switch the built-in model to Gemma 4: {}", e);
                return;
            }
            log::info!("Built-in model switched from {} to {}", cfg.model, GEMMA4_E2B);
        }
        s.gemma4_switch_done = true;
        if let Err(e) = settings::save(pool, &s).await {
            log::warn!("{}", e);
        }
    }

    // Download only for set-up installs (onboarding downloads it for new ones).
    let uses_gemma = matches!(SettingsRepository::get_model_config(pool).await, Ok(Some(c)) if c.provider == BUILTIN && c.model == GEMMA4_E2B);
    let onboarded = crate::onboarding::load_onboarding_status(app).await.map(|o| o.completed).unwrap_or(false);
    if !uses_gemma || !onboarded || super::require_signed_in(app).await.is_err() {
        return;
    }
    let Some(manager) = manager(app).await else { return };
    if !manager.is_model_ready(GEMMA4_E2B, true).await {
        log::info!("Downloading {} in the background", GEMMA4_E2B);
        let handle = app.clone();
        let progress = Box::new(move |p: crate::summary::summary_engine::model_manager::DownloadProgress| {
            let _ = handle.emit(
                "builtin-ai-download-progress",
                serde_json::json!({
                    "model": GEMMA4_E2B,
                    "progress": p.percent,
                    "downloaded_mb": p.downloaded_mb,
                    "total_mb": p.total_mb,
                    "speed_mbps": p.speed_mbps,
                    "status": "downloading"
                }),
            );
        });
        if let Err(e) = manager.download_model_detailed(GEMMA4_E2B, Some(progress)).await {
            log::warn!("Gemma 4 download did not finish (retried next start): {}", e);
            return;
        }
        let _ = app.emit(
            "builtin-ai-download-progress",
            serde_json::json!({ "model": GEMMA4_E2B, "progress": 100, "status": "completed" }),
        );
    }
    // Gemma is ready: free the disk space Qwen used.
    for old in OLD_MODELS {
        if manager.is_model_ready(old, false).await {
            match manager.delete_model(old).await {
                Ok(()) => log::info!("Deleted the old {} model", old),
                Err(e) => log::warn!("Could not delete {}: {}", old, e),
            }
        }
    }
}

async fn manager<R: Runtime>(app: &AppHandle<R>) -> Option<std::sync::Arc<ModelManager>> {
    let state = app.try_state::<ModelManagerState>()?;
    if state.0.lock().await.is_none() {
        if let Err(e) = init_model_manager(app).await {
            log::warn!("Model manager not available: {}", e);
            return None;
        }
    }
    let guard = state.0.lock().await;
    guard.as_ref().cloned()
}
