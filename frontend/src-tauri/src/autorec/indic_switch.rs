//! AIWAH: one-time removal of the IndicConformer model (`<app_data>/models/indic-conformer`,
//! 2.4 GB). Indian-language meetings are now transcribed by Sarvam online; only the small
//! language-detection model stays on this device.

use sqlx::SqlitePool;
use std::path::Path;
use tauri::{AppHandle, Runtime};

use super::{router, settings};

/// Run once per start, after the database is ready; stops retrying once the folder is gone.
pub async fn run<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool) {
    if settings::load(pool).await.indic_switch_done {
        return;
    }
    let Some(dir) = router::old_indic_dir(app) else { return };
    // The folder holds the "we downloaded the language model" marker; keep it alongside the models.
    router::carry_lid_marker(app);
    if !remove_dir(&dir) {
        return; // retried on the next start
    }
    // Reload so a switch saved meanwhile is kept.
    let mut s = settings::load(pool).await;
    s.indic_switch_done = true;
    if let Err(e) = settings::save(pool, &s).await {
        log::warn!("{}", e);
    }
}

/// Delete `dir` if it exists. False only when it exists and could not be removed.
fn remove_dir(dir: &Path) -> bool {
    if !dir.exists() {
        return true;
    }
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {
            log::info!("Deleted the old IndicConformer model");
            true
        }
        Err(e) => {
            log::warn!("Could not delete {}: {}", dir.display(), e);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_the_folder_and_everything_in_it() {
        let root = std::env::temp_dir().join(format!("aiwah-indic-switch-{}", std::process::id()));
        let dir = root.join("models").join("indic-conformer");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("model.onnx"), b"x").unwrap();
        std::fs::write(dir.join("sub").join("a"), b"y").unwrap();
        assert!(remove_dir(&dir));
        assert!(!dir.exists());
        assert!(remove_dir(&dir), "already gone counts as done");
        let _ = std::fs::remove_dir_all(&root);
    }
}
