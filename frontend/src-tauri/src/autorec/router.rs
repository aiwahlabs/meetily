//! AIWAH: after-call transcription. Nothing is transcribed during a call; when a recording is
//! saved this module transcribes the audio and tracks progress for the meeting page:
//!
//! - English and every other non-Indian language: Cohere Transcribe 2.0 nano, on this device.
//! - Indian languages: Sarvam Saaras online, written in English.
//!
//! The language comes from the meeting language picker when it names one, otherwise from
//! spoken-language identification on several windows of the recording (Whisper base,
//! restricted to English plus the Indian languages the user enabled).
//! On failure the audio stays and the meeting page offers Retry.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use super::speakers::Window;

pub const ENGINE_ENGLISH: &str = "cohere";
pub const ENGINE_SARVAM: &str = crate::speech_models::sarvam::ENGINE;

/// Where after-call transcription stands for a meeting. The meeting page follows it, and
/// reloads the transcript (and the summary the app starts on its own) when it is `done`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoutingState {
    pub meeting_id: String,
    /// pending | detecting | transcribing | done | failed
    pub state: String,
    pub language: Option<String>,
    pub engine: Option<String>,
    pub message: Option<String>,
    /// 0..=100 while transcribing
    pub progress: Option<u32>,
}

impl RoutingState {
    fn new(meeting_id: &str, state: &str) -> Self {
        Self { meeting_id: meeting_id.to_string(), state: state.to_string(), language: None, engine: None, message: None, progress: None }
    }
}

static STATES: Mutex<Option<HashMap<String, RoutingState>>> = Mutex::new(None);

fn set_state<R: Runtime>(app: &AppHandle<R>, st: RoutingState) {
    if let Ok(mut g) = STATES.lock() {
        let map = g.get_or_insert_with(HashMap::new);
        // Keep the map small: finished entries of older meetings are not needed.
        if map.len() > 50 {
            map.retain(|_, v| v.state != "done" && v.state != "failed");
        }
        map.insert(st.meeting_id.clone(), st.clone());
    }
    let _ = app.emit("aiwah-language-routing", st);
}

pub fn state_of(meeting_id: &str) -> Option<RoutingState> {
    STATES.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(meeting_id).cloned()))
}

fn is_active(state: &str) -> bool {
    matches!(state, "pending" | "detecting" | "transcribing")
}

/// True while any call is waiting for or going through after-call transcription.
pub fn busy() -> bool {
    STATES.lock().ok().and_then(|g| g.as_ref().map(|m| m.values().any(|s| is_active(&s.state)))).unwrap_or(false)
}

/// Called synchronously when a meeting is saved (or retried), before any async work, so the
/// meeting page already sees `pending` when it asks.
pub fn begin<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) {
    let mut st = RoutingState::new(meeting_id, "pending");
    st.message = Some("Waiting to transcribe the call\u{2026}".into());
    set_state(app, st);
}

/// Progress from the transcription job. Ignored unless this meeting is being worked on by the
/// after-call path (a re-transcribe from the dialog reports through its own events).
pub fn on_progress<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, stage: &str, percent: u32, message: &str) {
    let Some(mut st) = state_of(meeting_id).filter(|s| is_active(&s.state)) else { return };
    match stage {
        "detecting" => {
            st.state = "detecting".into();
            st.message = Some("Detecting the meeting language\u{2026}".into());
        }
        "transcribing" => {
            st.state = "transcribing".into();
            st.message = Some(message.to_string());
        }
        "decoding" | "vad" => {
            st.state = "transcribing".into();
            st.message = Some("Preparing the recording\u{2026}".into());
        }
        _ => {
            st.state = "transcribing".into();
            st.message = Some("Saving the transcript\u{2026}".into());
        }
    }
    st.progress = Some(percent.min(100));
    set_state(app, st);
}

// ── Stored status (survives a restart) ────────────────────────────────────────

async fn store_status(pool: &SqlitePool, meeting_id: &str, state: &str, message: Option<&str>) {
    let _ = sqlx::query(
        "INSERT OR REPLACE INTO aiwah_transcription_status (meeting_id, state, message, updated_at) VALUES (?, ?, ?, ?)",
    )
    .bind(meeting_id)
    .bind(state)
    .bind(message)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(pool)
    .await;
}

/// The page's view of a meeting: this session's state, else a failure remembered from before.
pub async fn state_for(pool: &SqlitePool, meeting_id: &str) -> Option<RoutingState> {
    if let Some(s) = state_of(meeting_id) {
        return Some(s);
    }
    let row: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT state, message FROM aiwah_transcription_status WHERE meeting_id = ? AND state = 'failed'")
            .bind(meeting_id)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    row.map(|(_, message)| RoutingState { message, ..RoutingState::new(meeting_id, "failed") })
}

/// On start: a run cut short by closing the app becomes a failure with a Retry.
pub async fn recover_interrupted(pool: &SqlitePool) {
    let _ = sqlx::query(
        "UPDATE aiwah_transcription_status SET state = 'failed', message = 'Transcription was interrupted. Retry to finish it.'
         WHERE state = 'running'",
    )
    .execute(pool)
    .await;
}

/// (language, engine) recorded for a meeting, if routing ran.
pub async fn meeting_language(pool: &SqlitePool, meeting_id: &str) -> (Option<String>, Option<String>) {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT language, engine FROM aiwah_meeting_language WHERE meeting_id = ?")
            .bind(meeting_id)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
    match row {
        Some((l, e)) => (Some(l), Some(e)),
        None => (None, None),
    }
}

async fn save_language(pool: &SqlitePool, meeting_id: &str, language: &str, engine: &str, detected: bool) {
    let _ = sqlx::query(
        "INSERT OR REPLACE INTO aiwah_meeting_language (meeting_id, language, engine, detected, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(meeting_id)
    .bind(language)
    .bind(engine)
    .bind(if detected { 1i64 } else { 0i64 })
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(pool)
    .await;
}

/// Base language code of a picker value: "ml-IN" -> "ml"; "auto"/"" -> None.
pub(crate) fn picker_language(pref: Option<&str>) -> Option<String> {
    let p = pref?.trim().to_ascii_lowercase();
    if p.is_empty() || p.starts_with("auto") {
        return None;
    }
    Some(p.split(['-', '_']).next().unwrap_or(&p).to_string())
}

pub fn is_indic(code: &str) -> bool {
    crate::indic_engine::SUPPORTED.iter().any(|(c, _)| *c == code)
}

// ── Language-detection model (Whisper base, multilingual) ─────────────────────
//
// The only model Indian-language support needs on this device. Stored where the Whisper
// engine keeps its models (`<app_data>/models/ggml-base.bin`) so the two share one copy.
// Tiny was rejected: it mislabelled Tamil as Kannada/Malayalam in testing; base got every
// test clip right.

const LID_FILE: &str = "ggml-base.bin";
const LID_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.bin";
const LID_SIZE: u64 = 147_951_465;
const LID_SHA256: &str = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe";
/// Marker next to the models: we downloaded the LID model, so removing it is ours to do.
const LID_OWNED_MARKER: &str = ".lid-model-owned";

fn models_dir<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("models"))
}

fn lid_path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    models_dir(app).map(|d| d.join(LID_FILE))
}

pub struct LidStatus {
    pub installed: bool,
    pub bytes_on_disk: u64,
    /// Bytes still to download (0 when installed).
    pub download_bytes: u64,
}

pub fn lid_pack_status<R: Runtime>(app: &AppHandle<R>) -> LidStatus {
    // Any multilingual Whisper model the user already has works for detection.
    if crate::indic_engine::lid::model_path(app).is_some() {
        let on_disk = lid_path(app).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        return LidStatus { installed: true, bytes_on_disk: on_disk, download_bytes: 0 };
    }
    LidStatus { installed: false, bytes_on_disk: 0, download_bytes: LID_SIZE }
}

/// Download the LID model if no usable Whisper model exists. `progress(bytes_done)`.
pub async fn download_lid_model<R: Runtime>(
    app: &AppHandle<R>,
    cancel: &tokio_util::sync::CancellationToken,
    progress: impl Fn(u64),
) -> Result<(), String> {
    use futures_util::StreamExt;
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;

    if lid_pack_status(app).installed {
        return Ok(());
    }
    let path = lid_path(app).ok_or("App data folder is not available")?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
    }
    let part = path.with_extension("bin.part");
    let resp = reqwest::Client::new()
        .get(LID_URL)
        .send()
        .await
        .map_err(|e| format!("Could not download the language model: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Could not download the language model (HTTP {})", resp.status()));
    }
    let mut file = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if cancel.is_cancelled() {
            drop(file);
            let _ = tokio::fs::remove_file(&part).await;
            return Err("Download cancelled".into());
        }
        let chunk = chunk.map_err(|e| format!("Download interrupted: {}", e))?;
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        done += chunk.len() as u64;
        progress(done);
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    let digest = format!("{:x}", hasher.finalize());
    if done != LID_SIZE || digest != LID_SHA256 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("The language model download was corrupted. Try again.".into());
    }
    tokio::fs::rename(&part, &path).await.map_err(|e| e.to_string())?;
    if let Some(dir) = models_dir(app) {
        let _ = std::fs::write(dir.join(LID_OWNED_MARKER), b"1");
    }
    Ok(())
}

/// Delete the LID model only if we downloaded it (the user may use it for Whisper).
pub fn delete_lid_model<R: Runtime>(app: &AppHandle<R>) {
    let marker = models_dir(app).map(|d| d.join(LID_OWNED_MARKER));
    if marker.as_deref().map(Path::exists).unwrap_or(false) {
        if let Some(p) = lid_path(app) {
            let _ = std::fs::remove_file(p);
        }
        if let Some(m) = marker {
            let _ = std::fs::remove_file(m);
        }
    }
}

/// Where the old IndicConformer files lived (deleted by `indic_switch`).
pub fn old_indic_dir<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    models_dir(app).map(|d| d.join("indic-conformer"))
}

/// Keep ownership of the LID model when the old Indian-languages folder (which held the
/// marker) is deleted.
pub fn carry_lid_marker<R: Runtime>(app: &AppHandle<R>) {
    let (Some(old), Some(models)) = (old_indic_dir(app), models_dir(app)) else { return };
    if old.join(LID_OWNED_MARKER).exists() {
        let _ = std::fs::write(models.join(LID_OWNED_MARKER), b"1");
    }
}

// ── The job ───────────────────────────────────────────────────────────────────

/// What a finished transcription decided.
#[derive(Debug, Clone)]
pub struct Transcribed {
    pub language: String,
    pub engine: String,
    pub detected: bool,
    pub note: Option<String>,
    /// No speech was found; there is nothing to summarize or sync.
    pub empty: bool,
}

/// Transcribe a saved meeting's audio and store the lines (replacing any earlier ones).
/// On failure the state becomes `failed` (with a message and a stored Retry) and the audio is
/// untouched. Does not mark the meeting `done`: the caller does that with `complete` after the
/// speaker labels and the summary are in place.
pub async fn transcribe<R: Runtime>(
    app: &AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    timeline: Vec<Window>,
) -> Result<Transcribed, String> {
    store_status(pool, meeting_id, "running", None).await;
    let folder: Option<String> = sqlx::query_as::<_, (Option<String>,)>("SELECT folder_path FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|(f,)| f);
    let Some(folder) = folder.filter(|f| crate::audio::retranscription::find_audio_file(Path::new(f)).is_ok()) else {
        return Err(fail(app, pool, meeting_id, "This meeting has no recording to transcribe.".into()).await);
    };
    let pref = crate::get_language_preference_internal();
    // Language detection and the picker are applied inside the job; "cohere" means "route".
    let result = crate::audio::retranscription::start_retranscription(
        app.clone(),
        meeting_id.to_string(),
        folder,
        pref,
        None,
        Some(ENGINE_ENGLISH.to_string()),
        timeline,
        true,
    )
    .await;
    match result {
        Ok(r) => {
            let language = r.language.unwrap_or_else(|| "en".into());
            let engine = r.engine.unwrap_or_else(|| ENGINE_ENGLISH.into());
            save_language(pool, meeting_id, &language, &engine, r.detected).await;
            Ok(Transcribed { language, engine, detected: r.detected, note: r.note, empty: false })
        }
        Err(e) if e.to_string() == crate::audio::post_transcribe::NO_SPEECH => {
            // Nothing was said: an empty transcript, not an error.
            let _ = sqlx::query("DELETE FROM transcripts WHERE meeting_id = ?").bind(meeting_id).execute(pool).await;
            save_language(pool, meeting_id, "en", ENGINE_ENGLISH, false).await;
            Ok(Transcribed {
                language: "en".into(),
                engine: ENGINE_ENGLISH.into(),
                detected: false,
                note: Some("No speech was detected in this recording.".into()),
                empty: true,
            })
        }
        Err(e) => {
            log::warn!("After-call transcription failed: {}", e);
            Err(fail(app, pool, meeting_id, friendly(&e.to_string())).await)
        }
    }
}

fn friendly(e: &str) -> String {
    if e.contains(crate::speech_models::sarvam::NOT_SET_UP) {
        crate::speech_models::sarvam::NOT_SET_UP.to_string()
    } else {
        e.to_string()
    }
}

async fn fail<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool, meeting_id: &str, message: String) -> String {
    store_status(pool, meeting_id, "failed", Some(&message)).await;
    let mut st = RoutingState::new(meeting_id, "failed");
    st.message = Some(message.clone());
    set_state(app, st);
    message
}

/// Mark the meeting's transcript ready (the page reloads it and the summary).
pub async fn complete<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool, meeting_id: &str, t: &Transcribed) {
    store_status(pool, meeting_id, "done", None).await;
    set_state(
        app,
        RoutingState {
            meeting_id: meeting_id.to_string(),
            state: "done".into(),
            language: Some(t.language.clone()),
            engine: Some(t.engine.clone()),
            message: t.note.clone(),
            progress: Some(100),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_language_forms() {
        assert_eq!(picker_language(Some("ml-IN")).as_deref(), Some("ml"));
        assert_eq!(picker_language(Some("EN")).as_deref(), Some("en"));
        assert_eq!(picker_language(Some("auto")), None);
        assert_eq!(picker_language(Some("auto-translate")), None);
        assert_eq!(picker_language(Some(" ")), None);
        assert_eq!(picker_language(None), None);
    }

    #[test]
    fn indian_languages_are_known() {
        assert!(is_indic("ml") && is_indic("ta") && is_indic("hi"));
        assert!(!is_indic("en") && !is_indic("de"));
    }

    #[test]
    fn missing_keys_message_is_plain() {
        let raw = format!("Something failed: {}", crate::speech_models::sarvam::NOT_SET_UP);
        assert_eq!(friendly(&raw), "Indian-language transcription isn't set up in this build.");
        assert_eq!(friendly("disk full"), "disk full");
    }
}
