//! Tauri commands for the Cohere English model, in the shape the frontend uses for the
//! other local engines (`*_init`, `*_has_available_models`, `*_get_available_models`),
//! plus download and cancel. Download events mirror Parakeet's:
//! `cohere-model-download-progress` / `-complete` / `-error`.

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio_util::sync::CancellationToken;

use super::cohere;

static DOWNLOAD: Mutex<Option<CancellationToken>> = Mutex::new(None);

pub fn is_downloading() -> bool {
    DOWNLOAD.lock().map(|g| g.is_some()).unwrap_or(false)
}

#[derive(Debug, Serialize)]
pub struct CohereModelInfo {
    pub name: String,
    pub size_mb: u64,
    /// "Available", "Missing" or "Downloading" (matches the other engines' model lists).
    pub status: String,
}

fn installed<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.path().app_data_dir().map(|d| cohere::installed(&d)).unwrap_or(false)
}

/// Download (or resume) the model, then apply the 8-bit fix. Cancelling is not an error.
pub async fn download<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    crate::autorec::require_signed_in(app).await?; // models only after company sign-in
    let data = app.path().app_data_dir().map_err(|_| "App data folder is not available".to_string())?;
    let token = {
        let mut g = DOWNLOAD.lock().map_err(|_| "Download state is unavailable".to_string())?;
        if g.is_some() {
            return Err("Download already in progress".to_string());
        }
        let t = CancellationToken::new();
        *g = Some(t.clone());
        t
    };

    let started = std::time::Instant::now();
    let window = Mutex::new((started, 0u64));
    let emit = |done: u64, total: u64| {
        let speed = match window.lock() {
            Ok(mut w) => {
                let secs = w.0.elapsed().as_secs_f64();
                if secs >= 1.0 {
                    let s = done.saturating_sub(w.1) as f64 / 1_048_576.0 / secs;
                    *w = (std::time::Instant::now(), done);
                    Some(s)
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        let mut payload = serde_json::json!({
            "modelName": cohere::MODEL_NAME,
            // Held at 99 until the 8-bit fix has been applied; the completed event follows.
            "progress": if total == 0 { 0 } else { (done * 100 / total).min(99) },
            "downloaded_bytes": done,
            "total_bytes": total,
            "downloaded_mb": done as f64 / 1_048_576.0,
            "total_mb": total as f64 / 1_048_576.0,
            "status": "downloading",
        });
        if let Some(s) = speed {
            payload["speed_mbps"] = serde_json::json!(s);
        }
        let _ = app.emit("cohere-model-download-progress", payload);
    };

    let result = super::fetch::download(&super::cohere::model_dir(&data), cohere::FILES, cohere::PATCH, &token, emit).await;
    if let Ok(mut g) = DOWNLOAD.lock() {
        *g = None;
    }

    match result {
        Ok(()) => {
            let _ = app.emit(
                "cohere-model-download-progress",
                serde_json::json!({ "modelName": cohere::MODEL_NAME, "progress": 100, "status": "completed" }),
            );
            let _ = app.emit("cohere-model-download-complete", serde_json::json!({ "modelName": cohere::MODEL_NAME }));
            crate::tray::update_tray_menu(app);
            Ok(())
        }
        Err(e) if super::fetch::is_download_cancelled(&e) => {
            let _ = app.emit(
                "cohere-model-download-progress",
                serde_json::json!({ "modelName": cohere::MODEL_NAME, "progress": 0, "status": "cancelled" }),
            );
            Ok(())
        }
        Err(e) => {
            let _ = app.emit(
                "cohere-model-download-error",
                serde_json::json!({ "modelName": cohere::MODEL_NAME, "error": e.to_string() }),
            );
            Err(format!("Failed to download the English speech model: {}", e))
        }
    }
}

#[tauri::command]
pub async fn cohere_init() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
pub async fn cohere_has_available_models<R: Runtime>(app: AppHandle<R>) -> Result<bool, String> {
    Ok(installed(&app))
}

#[tauri::command]
pub async fn cohere_get_available_models<R: Runtime>(app: AppHandle<R>) -> Result<Vec<CohereModelInfo>, String> {
    let size = super::fetch::total_bytes(cohere::FILES) / (1024 * 1024);
    let status = if installed(&app) {
        "Available"
    } else if is_downloading() {
        "Downloading"
    } else {
        "Missing"
    };
    Ok(vec![CohereModelInfo { name: cohere::MODEL_NAME.to_string(), size_mb: size, status: status.to_string() }])
}

#[tauri::command]
pub async fn cohere_download_model<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    download(&app).await
}

#[tauri::command]
pub async fn cohere_cancel_download() -> Result<(), String> {
    if let Ok(g) = DOWNLOAD.lock() {
        if let Some(t) = g.as_ref() {
            t.cancel();
        }
    }
    Ok(())
}
