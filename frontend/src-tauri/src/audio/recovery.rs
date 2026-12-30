//! AIWAH: a recording interrupted by a quit, kill or crash becomes a meeting on the next start.
//!
//! The audio is already on disk while recording (`.checkpoints/audio_chunk_NNN.mp4`, one every
//! 30 s). This module also keeps there what only memory held until the meeting was saved:
//! `recording.json` (title, start and stop, platform, calendar event and guests) and `levels.bin`
//! (me/them loudness, for the speaker labels).
//!
//! A folder is offered for recovery when its recording never reached the database. The chunks are
//! removed only after the meeting is saved, and only if every one of them made it into the audio.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use log::{info, warn};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tauri::{AppHandle, Manager, Runtime};
use uuid::Uuid;

use super::ffmpeg::find_ffmpeg_path;
use crate::autorec::calendar::CalendarEvent;
use crate::autorec::meta::{self, RecordingContext, RecordingSpan};
use crate::autorec::platform::CallPlatform;
use crate::autorec::speakers::{self, Window};
use crate::state::AppState;

const SIDECAR: &str = "recording.json";
const LEVELS: &str = "levels.bin";
const CHECKPOINTS: &str = ".checkpoints";
const AUDIO: &str = "audio.mp4";
const MERGING: &str = "audio.recovering.mp4";
const SNAPSHOT_EVERY: Duration = Duration::from_secs(15);
/// Audio length of one checkpoint.
const CHUNK_SECONDS: f64 = 30.0;

/// This run of the app. Its own recordings are saved by the normal path, never recovered.
pub fn run_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| Uuid::new_v4().to_string())
}

// ── recording.json ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Sidecar {
    pub run_id: String,
    pub title: String,
    pub started_at: Option<DateTime<Utc>>,
    /// Set when the recording was stopped normally (also by Quit).
    pub ended_at: Option<DateTime<Utc>>,
    pub call: Option<SavedCall>,
    /// Set once the meeting is in the database.
    pub meeting_id: Option<String>,
    /// The user chose not to recover it.
    pub dismissed: bool,
}

/// [`RecordingContext`] as stored on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedCall {
    pub platform: CallPlatform,
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    pub source: String,
    pub event: Option<CalendarEvent>,
    pub title: Option<String>,
    pub conference_code: Option<String>,
}

impl SavedCall {
    fn from_context(c: &RecordingContext) -> Self {
        Self {
            platform: c.platform,
            app_name: c.app_name.clone(),
            app_id: c.app_id.clone(),
            source: c.source.to_string(),
            // The invite text is not needed to save the meeting.
            event: c.event.clone().map(|mut e| {
                e.description = None;
                e
            }),
            title: c.title.clone(),
            conference_code: c.conference_code.clone(),
        }
    }

    fn into_context(self, started_at: DateTime<Utc>) -> RecordingContext {
        RecordingContext {
            platform: self.platform,
            app_name: self.app_name,
            app_id: self.app_id,
            source: match self.source.as_str() {
                "prompt" => "prompt",
                "calendar" => "calendar",
                _ => "manual",
            },
            event: self.event,
            title: self.title,
            started_at,
            conference_code: self.conference_code,
        }
    }
}

/// One writer at a time: the snapshot loop, stop and save all update the same file.
static SIDECAR_LOCK: Mutex<()> = Mutex::new(());

pub fn read_sidecar(folder: &Path) -> Option<Sidecar> {
    let text = std::fs::read_to_string(folder.join(SIDECAR)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn update_sidecar(folder: &Path, change: impl FnOnce(&mut Sidecar)) -> Result<()> {
    let _lock = SIDECAR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut sidecar = read_sidecar(folder).unwrap_or_default();
    change(&mut sidecar);
    write_atomic(&folder.join(SIDECAR), &serde_json::to_vec_pretty(&sidecar)?)
}

// ── levels.bin ────────────────────────────────────────────────────────────────

fn encode_levels(windows: &[Window]) -> Vec<u8> {
    windows.iter().flat_map(|w| [w.t, w.len, w.mic, w.sys]).flat_map(f32::to_le_bytes).collect()
}

fn decode_levels(bytes: &[u8]) -> Vec<Window> {
    bytes
        .chunks_exact(16)
        .map(|b| {
            let at = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            Window { t: at(0), len: at(4), mic: at(8), sys: at(12) }
        })
        .collect()
}

fn read_levels(folder: &Path) -> Vec<Window> {
    std::fs::read(folder.join(LEVELS)).map(|b| decode_levels(&b)).unwrap_or_default()
}

// ── While recording ───────────────────────────────────────────────────────────

/// Changes when a recording starts or stops, which ends the previous snapshot loop.
static SESSION: AtomicU64 = AtomicU64::new(0);

/// Keep what the watcher and the pipeline know about this call next to its audio.
fn snapshot(folder: &Path, started_at: DateTime<Utc>) {
    // A context older than this recording belongs to an earlier one.
    let call = meta::current()
        .filter(|c| c.started_at >= started_at - chrono::Duration::seconds(60))
        .map(|c| SavedCall::from_context(&c));
    if let Some(call) = call {
        if let Err(e) = update_sidecar(folder, |s| s.call = Some(call)) {
            warn!("Could not save the call details of the recording: {}", e);
        }
    }
    let levels = speakers::snapshot();
    if !levels.is_empty() {
        if let Err(e) = write_atomic(&folder.join(LEVELS), &encode_levels(&levels)) {
            warn!("Could not save the recording levels: {}", e);
        }
    }
}

/// A recording has started in `folder`.
pub fn begin(folder: PathBuf, title: String) {
    let session = SESSION.fetch_add(1, Ordering::SeqCst) + 1;
    let started_at = Utc::now();
    if let Err(e) = update_sidecar(&folder, |s| {
        s.run_id = run_id().to_string();
        s.title = title;
        s.started_at = Some(started_at);
    }) {
        warn!("Could not save the recording details: {}", e);
    }
    tauri::async_runtime::spawn(async move {
        while SESSION.load(Ordering::SeqCst) == session {
            snapshot(&folder, started_at);
            tokio::time::sleep(SNAPSHOT_EVERY).await;
        }
    });
}

/// The recording in `folder` was asked to stop.
pub fn finish(folder: &Path) {
    SESSION.fetch_add(1, Ordering::SeqCst);
    let Some(started_at) = read_sidecar(folder).and_then(|s| s.started_at) else { return };
    snapshot(folder, started_at);
    if let Err(e) = update_sidecar(folder, |s| s.ended_at = Some(Utc::now())) {
        warn!("Could not save the recording stop time: {}", e);
    }
}

/// The meeting of this recording is in the database: never offer the folder again.
pub fn mark_saved(folder: &Path, meeting_id: &str) {
    if read_sidecar(folder).is_none() {
        return;
    }
    if let Err(e) = update_sidecar(folder, |s| s.meeting_id = Some(meeting_id.to_string())) {
        warn!("Could not mark the recording as saved: {}", e);
    }
}

// ── Finding interrupted recordings ────────────────────────────────────────────

/// Meetings already in the database.
#[derive(Debug, Default)]
pub struct Saved {
    ids: HashSet<String>,
    by_folder: HashMap<String, String>,
}

impl Saved {
    pub async fn load(pool: &SqlitePool) -> Result<Self> {
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT id, folder_path FROM meetings").fetch_all(pool).await?;
        let mut saved = Self::default();
        for (id, folder) in rows {
            if let Some(folder) = folder {
                saved.by_folder.insert(folder_key(Path::new(&folder)), id.clone());
            }
            saved.ids.insert(id);
        }
        Ok(saved)
    }

    fn meeting_of(&self, folder: &Path, sidecar: Option<&Sidecar>) -> Option<String> {
        self.by_folder.get(&folder_key(folder)).cloned().or_else(|| {
            sidecar.and_then(|s| s.meeting_id.clone()).filter(|id| self.ids.contains(id))
        })
    }
}

fn folder_key(folder: &Path) -> String {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()).to_string_lossy().into_owned()
}

/// A recording that never reached the database, or a saved meeting that lost its audio.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub folder: PathBuf,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    /// Checkpoints in order.
    pub chunks: Vec<PathBuf>,
    /// Stopped properly (Quit) and only not saved: needs no question.
    pub finished: bool,
    /// The meeting that lost its audio.
    pub meeting_id: Option<String>,
}

impl Candidate {
    /// Length of the recording for the recovery list.
    pub fn duration_seconds(&self) -> f64 {
        if self.chunks.is_empty() {
            (self.ended_at - self.started_at).num_milliseconds().max(0) as f64 / 1000.0
        } else {
            self.chunks.len() as f64 * CHUNK_SECONDS
        }
    }
}

fn checkpoint_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder.join(CHECKPOINTS)) else { return Vec::new() };
    let mut chunks: Vec<(u32, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let number = e.file_name().to_str()?.strip_prefix("audio_chunk_")?.strip_suffix(".mp4")?.parse::<u32>().ok()?;
            Some((number, e.path()))
        })
        .collect();
    chunks.sort();
    chunks.into_iter().map(|(_, p)| p).collect()
}

fn read_metadata(folder: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(folder.join("metadata.json")).ok()?).ok()
}

fn modified(path: &Path) -> Option<DateTime<Utc>> {
    Some(std::fs::metadata(path).ok()?.modified().ok()?.into())
}

/// `None` when there is nothing to recover in `folder`.
pub fn inspect(folder: &Path, saved: &Saved, current_run: &str) -> Option<Candidate> {
    let chunks = checkpoint_files(folder);
    let audio = folder.join(AUDIO);
    let has_audio = std::fs::metadata(&audio).map(|m| m.len() > 0).unwrap_or(false);
    let sidecar = read_sidecar(folder);
    if sidecar.as_ref().is_some_and(|s| s.dismissed || s.run_id == current_run) {
        return None;
    }
    let metadata = read_metadata(folder);
    let meta_str = |key: &str| metadata.as_ref().and_then(|m| m.get(key)).and_then(|v| v.as_str());
    let meeting_id = saved.meeting_of(folder, sidecar.as_ref());
    if meeting_id.is_some() {
        // Saved, but the checkpoints were never merged.
        if has_audio || chunks.is_empty() {
            return None;
        }
    } else if let Some(s) = &sidecar {
        // A meeting id that is not in the database is a meeting the user deleted.
        if s.meeting_id.is_some() || (chunks.is_empty() && !has_audio) {
            return None;
        }
    } else if meta_str("status") != Some("recording") || chunks.is_empty() {
        // Folders from before recording.json: only ones cut off while recording.
        return None;
    }

    let started_at = sidecar
        .as_ref()
        .and_then(|s| s.started_at)
        .or_else(|| meta_str("created_at").and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.with_timezone(&Utc)))
        .or_else(|| modified(folder))?;
    // The last thing written is the best guess for the end. Copied files can have any date.
    let plausible = |t: &DateTime<Utc>| *t >= started_at && *t - started_at < chrono::Duration::hours(24);
    let ended_at = sidecar
        .as_ref()
        .and_then(|s| s.ended_at)
        .or_else(|| chunks.last().and_then(|c| modified(c)).filter(plausible))
        .or_else(|| modified(&audio).filter(plausible))
        .unwrap_or_else(|| started_at + chrono::Duration::seconds((chunks.len() as f64 * CHUNK_SECONDS) as i64));
    let title = sidecar
        .as_ref()
        .map(|s| s.title.clone())
        .filter(|t| !t.trim().is_empty())
        .or_else(|| meta_str("meeting_name").map(str::to_string))
        .or_else(|| folder.file_name().map(|n| n.to_string_lossy().into_owned()))?;
    let finished = meeting_id.is_none()
        && chunks.is_empty()
        && has_audio
        && sidecar.as_ref().is_some_and(|s| s.ended_at.is_some());
    Some(Candidate { folder: folder.to_path_buf(), title, started_at, ended_at, chunks, finished, meeting_id })
}

/// All interrupted recordings under `root`, newest first. `active` is being recorded right now.
pub fn scan(root: &Path, saved: &Saved, current_run: &str, active: Option<&Path>) -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let active = active.map(folder_key);
    let mut found: Vec<Candidate> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir() && active.as_deref() != Some(folder_key(p).as_str()))
        .filter_map(|p| inspect(&p, saved, current_run))
        .collect();
    found.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    found
}

// ── Recovering ────────────────────────────────────────────────────────────────

/// Seconds of audio in a file; `None` when it cannot be read (cut off while being written).
fn audio_seconds(path: &Path) -> Option<f64> {
    super::import::extract_duration_from_metadata(path)
        .ok()
        .or_else(|| super::decoder::decode_audio_file(path).ok().map(|a| a.duration_seconds))
        .filter(|s| *s > 0.0)
}

/// Join the readable checkpoints into `audio.mp4`. Returns whether all of them are in it.
/// The checkpoints themselves are left alone.
fn merge_audio(folder: &Path, chunks: &[PathBuf]) -> Result<bool> {
    let audio = folder.join(AUDIO);
    let existing = audio_seconds(&audio);
    let readable: Vec<&PathBuf> = chunks.iter().filter(|c| audio_seconds(c).is_some()).collect();
    let complete = readable.len() == chunks.len();
    if readable.is_empty() {
        return match existing {
            Some(_) => Ok(complete),
            None => Err(anyhow!("The recording has no readable audio")),
        };
    }

    // Names relative to the list file, so quotes in the meeting title cannot break it.
    let list = folder.join(CHECKPOINTS).join("concat_list.txt");
    let names: String = readable
        .iter()
        .filter_map(|c| c.file_name())
        .map(|n| format!("file '{}'\n", n.to_string_lossy()))
        .collect();
    std::fs::write(&list, names)?;

    let ffmpeg = find_ffmpeg_path().ok_or_else(|| anyhow!("FFmpeg not found"))?;
    let merging = folder.join(MERGING);
    let mut command = std::process::Command::new(ffmpeg);
    command.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list).args(["-c", "copy", "-y"]).arg(&merging);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().context("Could not run FFmpeg")?;
    let merged = output.status.success().then(|| audio_seconds(&merging)).flatten();
    let Some(merged) = merged else {
        let _ = std::fs::remove_file(&merging);
        return Err(anyhow!("Could not join the recording: {}", String::from_utf8_lossy(&output.stderr)));
    };
    // A stop cut off while deleting checkpoints leaves a full audio.mp4 and only some of them.
    if existing.is_some_and(|e| e >= merged - 1.0) {
        std::fs::remove_file(&merging)?;
    } else {
        std::fs::rename(&merging, &audio)?;
    }
    Ok(complete)
}

async fn insert_meeting(pool: &SqlitePool, c: &Candidate) -> Result<String> {
    let id = format!("meeting-{}", Uuid::new_v4());
    // Like every meeting, dated at the end of its recording.
    sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at, folder_path) VALUES (?, ?, ?, ?, ?)")
        .bind(&id)
        .bind(&c.title)
        .bind(c.ended_at)
        .bind(Utc::now())
        .bind(c.folder.to_string_lossy().into_owned())
        .execute(pool)
        .await
        .context("Could not save the meeting")?;
    Ok(id)
}

fn complete_metadata(folder: &Path, meeting_id: &str, c: &Candidate, seconds: Option<f64>) -> Result<()> {
    let mut metadata = read_metadata(folder).unwrap_or_else(|| serde_json::json!({ "version": "1.0" }));
    let map = metadata.as_object_mut().ok_or_else(|| anyhow!("metadata.json is not an object"))?;
    map.insert("meeting_id".into(), meeting_id.into());
    map.insert("status".into(), "completed".into());
    map.insert("completed_at".into(), c.ended_at.to_rfc3339().into());
    map.insert("audio_file".into(), AUDIO.into());
    map.insert("duration_seconds".into(), serde_json::json!(seconds));
    write_atomic(&folder.join("metadata.json"), &serde_json::to_vec_pretty(&metadata)?)
}

/// A meeting made from an interrupted recording, ready to be transcribed.
#[derive(Debug)]
pub struct Recovered {
    pub meeting_id: String,
    pub title: String,
    /// Some audio could not be read; the checkpoints were kept.
    pub partial: bool,
    pub levels: Vec<Window>,
}

/// Recoveries run one at a time, so a folder cannot become two meetings.
static RECOVERING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Turn the recording in `folder` into a meeting. Transcription and HQ sync are the caller's.
pub async fn recover_folder(pool: &SqlitePool, folder: &Path, current_run: &str) -> Result<Recovered> {
    let _one = RECOVERING.lock().await;
    let saved = Saved::load(pool).await?;
    let c = inspect(folder, &saved, current_run).ok_or_else(|| anyhow!("There is nothing to recover here"))?;

    let (dir, chunks) = (c.folder.clone(), c.chunks.clone());
    let (complete, seconds) = tokio::task::spawn_blocking(move || {
        let complete = if chunks.is_empty() { true } else { merge_audio(&dir, &chunks)? };
        let seconds = audio_seconds(&dir.join(AUDIO)).ok_or_else(|| anyhow!("The recording has no readable audio"))?;
        Ok::<_, anyhow::Error>((complete, seconds))
    })
    .await??;

    let sidecar = read_sidecar(folder).unwrap_or_default();
    let meeting_id = match &c.meeting_id {
        Some(id) => id.clone(),
        None => {
            let id = insert_meeting(pool, &c).await?;
            let me = speakers::me_identity(pool).await.0;
            let me = me.or(crate::hq::load_settings(pool).await.ok().and_then(|s| s.user_email));
            let call = sidecar.call.map(|call| call.into_context(c.started_at));
            let span = RecordingSpan { started: Some(c.started_at), ended: Some(c.ended_at) };
            meta::persist_call(pool, &id, me.as_deref(), call, span).await;
            id
        }
    };

    // From here the meeting exists; a failure below must not lose it.
    if let Err(e) = update_sidecar(folder, |s| s.meeting_id = Some(meeting_id.clone())) {
        warn!("Could not mark the recording as saved: {}", e);
    }
    if let Err(e) = complete_metadata(folder, &meeting_id, &c, Some(seconds)) {
        warn!("Could not update metadata.json: {}", e);
    }
    if complete {
        if let Err(e) = std::fs::remove_dir_all(folder.join(CHECKPOINTS)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("Could not remove the checkpoints: {}", e);
            }
        }
    }
    info!("Recovered an interrupted recording as {} ({:.0}s, complete: {})", meeting_id, seconds, complete);
    Ok(Recovered { meeting_id, title: c.title, partial: !complete, levels: read_levels(folder) })
}

// ── Commands ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterruptedRecording {
    pub folder_path: String,
    pub title: String,
    /// Unix ms.
    pub started_at: i64,
    pub ended_at: i64,
    pub duration_seconds: f64,
    pub finished: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryResult {
    pub meeting_id: String,
    pub title: String,
    pub partial: bool,
}

fn pool_of<R: Runtime>(app: &AppHandle<R>) -> Result<SqlitePool, String> {
    app.try_state::<AppState>()
        .map(|s| s.db_manager.pool().clone())
        .ok_or_else(|| "The app is still starting".to_string())
}

/// Only folders directly inside the recordings folder can be recovered or dismissed.
fn recording_folder(path: &str) -> Result<PathBuf, String> {
    let root = super::recording_preferences::get_default_recordings_folder();
    let folder = PathBuf::from(path);
    let inside = folder.canonicalize().ok().zip(root.canonicalize().ok()).is_some_and(|(f, r)| f.parent() == Some(r.as_path()));
    if inside {
        Ok(folder)
    } else {
        Err("Not a recording folder".to_string())
    }
}

#[tauri::command]
pub async fn list_interrupted_recordings<R: Runtime>(app: AppHandle<R>) -> Result<Vec<InterruptedRecording>, String> {
    let pool = pool_of(&app)?;
    let saved = Saved::load(&pool).await.map_err(|e| e.to_string())?;
    let active = super::recording_commands::get_meeting_folder_path().await?.map(PathBuf::from);
    let root = super::recording_preferences::get_default_recordings_folder();
    let found = tokio::task::spawn_blocking(move || scan(&root, &saved, run_id(), active.as_deref()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .map(|c| InterruptedRecording {
            folder_path: c.folder.to_string_lossy().into_owned(),
            title: c.title.clone(),
            started_at: c.started_at.timestamp_millis(),
            ended_at: c.ended_at.timestamp_millis(),
            duration_seconds: c.duration_seconds(),
            finished: c.finished,
        })
        .collect())
}

#[tauri::command]
pub async fn recover_interrupted_recording<R: Runtime>(app: AppHandle<R>, folder_path: String) -> Result<RecoveryResult, String> {
    let folder = recording_folder(&folder_path)?;
    let pool = pool_of(&app)?;
    let r = recover_folder(&pool, &folder, run_id()).await.map_err(|e| {
        warn!("Recording recovery failed: {}", e);
        e.to_string()
    })?;
    crate::hq::on_meeting_recovered(&app, &r.meeting_id, r.levels);
    Ok(RecoveryResult { meeting_id: r.meeting_id, title: r.title, partial: r.partial })
}

/// Stop offering a recording. Its files stay where they are.
#[tauri::command]
pub async fn dismiss_interrupted_recording(folder_path: String) -> Result<(), String> {
    let folder = recording_folder(&folder_path)?;
    update_sidecar(&folder, |s| s.dismissed = true).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::encode::encode_single_audio;
    use tempfile::tempdir;

    async fn pool() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    /// A folder as it is left when the app dies mid-call, before recording.json existed.
    fn cut_off(root: &Path, name: &str) -> PathBuf {
        let folder = root.join(name);
        std::fs::create_dir_all(folder.join(CHECKPOINTS)).unwrap();
        let metadata = serde_json::json!({
            "meeting_name": "Weekly sync", "meeting_id": null,
            "created_at": Utc::now().to_rfc3339(), "status": "recording"
        });
        std::fs::write(folder.join("metadata.json"), metadata.to_string()).unwrap();
        folder
    }

    fn chunk(folder: &Path, number: u32, seconds: usize) -> PathBuf {
        let path = folder.join(CHECKPOINTS).join(format!("audio_chunk_{:03}.mp4", number));
        let samples = vec![0.25f32; 48_000 * seconds];
        encode_single_audio(bytemuck::cast_slice(&samples), 48_000, 1, &path).unwrap();
        path
    }

    fn sidecar(folder: &Path, s: &Sidecar) {
        std::fs::write(folder.join(SIDECAR), serde_json::to_vec(s).unwrap()).unwrap();
    }

    fn call() -> SavedCall {
        SavedCall {
            platform: CallPlatform::GoogleMeet,
            app_name: Some("Google Chrome".into()),
            app_id: None,
            source: "calendar".into(),
            event: Some(CalendarEvent {
                id: "event-1".into(),
                title: "Weekly sync".into(),
                start: at("2026-12-30T08:30:00Z"),
                end: at("2026-12-30T09:00:00Z"),
                meeting_url: None,
                attendees: vec![crate::autorec::calendar::EventAttendee {
                    email: "guest@example.com".into(),
                    name: Some("Guest".into()),
                    is_self: false,
                    response: None,
                    is_organizer: false,
                    optional: false,
                }],
                organizer_email: None,
                self_response: None,
                description: None,
                all_day: false,
                html_link: None,
                ical_uid: None,
                recurring_event_id: None,
                original_start: None,
                conference_code: None,
            }),
            title: None,
            conference_code: Some("abc-defg-hij".into()),
        }
    }

    #[test]
    fn levels_survive_the_round_trip() {
        let windows = vec![Window { t: 0.0, len: 0.6, mic: 0.1, sys: 0.0 }, Window { t: 0.6, len: 0.6, mic: 0.0, sys: 0.2 }];
        assert_eq!(decode_levels(&encode_levels(&windows)), windows);
        // A torn last window is dropped.
        assert_eq!(decode_levels(&encode_levels(&windows)[..20]), windows[..1]);
    }

    #[test]
    fn chunks_are_ordered_by_number() {
        let dir = tempdir().unwrap();
        let checkpoints = dir.path().join(CHECKPOINTS);
        std::fs::create_dir_all(&checkpoints).unwrap();
        for name in ["audio_chunk_1000.mp4", "audio_chunk_999.mp4", "audio_chunk_002.mp4", "concat_list.txt"] {
            std::fs::write(checkpoints.join(name), b"x").unwrap();
        }
        let names: Vec<_> = checkpoint_files(dir.path()).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["audio_chunk_002.mp4", "audio_chunk_999.mp4", "audio_chunk_1000.mp4"]);
    }

    #[test]
    fn only_unsaved_recordings_are_offered() {
        let dir = tempdir().unwrap();
        let folder = cut_off(dir.path(), "cut");
        std::fs::write(folder.join(CHECKPOINTS).join("audio_chunk_000.mp4"), b"x").unwrap();
        let none = Saved::default();
        let found = scan(dir.path(), &none, "now", None);
        assert_eq!(found.len(), 1);
        assert!(!found[0].finished);
        assert_eq!(found[0].title, "Weekly sync");

        // Being recorded right now, or by this run of the app.
        assert!(scan(dir.path(), &none, "now", Some(&folder)).is_empty());
        sidecar(&folder, &Sidecar { run_id: "now".into(), ..Default::default() });
        assert!(inspect(&folder, &none, "now").is_none());
        // Dismissed, or saved and then deleted by the user.
        sidecar(&folder, &Sidecar { run_id: "before".into(), dismissed: true, ..Default::default() });
        assert!(inspect(&folder, &none, "now").is_none());
        sidecar(&folder, &Sidecar { run_id: "before".into(), meeting_id: Some("meeting-gone".into()), ..Default::default() });
        assert!(inspect(&folder, &none, "now").is_none());

        // Stopped by Quit: audio merged, only not saved.
        std::fs::remove_dir_all(folder.join(CHECKPOINTS)).unwrap();
        std::fs::write(folder.join(AUDIO), b"x").unwrap();
        sidecar(&folder, &Sidecar {
            run_id: "before".into(),
            started_at: Some(at("2026-12-30T08:31:00Z")),
            ended_at: Some(at("2026-12-30T09:10:00Z")),
            ..Default::default()
        });
        assert!(inspect(&folder, &none, "now").unwrap().finished);
    }

    #[test]
    fn an_old_finished_recording_is_left_alone() {
        let dir = tempdir().unwrap();
        let folder = dir.path().join("old");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("metadata.json"), r#"{"status":"completed","meeting_id":null}"#).unwrap();
        std::fs::write(folder.join(AUDIO), b"x").unwrap();
        assert!(inspect(&folder, &Saved::default(), "now").is_none());
    }

    #[tokio::test]
    async fn a_cut_off_call_becomes_a_meeting_with_its_time_platform_and_guests() {
        let dir = tempdir().unwrap();
        let pool = pool().await;
        // The apostrophe used to break FFmpeg's file list.
        let folder = cut_off(dir.path(), "Dana's call");
        chunk(&folder, 0, 2);
        chunk(&folder, 1, 2);
        let started = Utc::now() - chrono::Duration::minutes(39);
        sidecar(&folder, &Sidecar {
            run_id: "before".into(),
            title: "Weekly sync".into(),
            started_at: Some(started),
            call: Some(call()),
            ..Default::default()
        });
        std::fs::write(folder.join(LEVELS), encode_levels(&[Window { t: 0.0, len: 0.6, mic: 0.1, sys: 0.0 }])).unwrap();

        let r = recover_folder(&pool, &folder, "now").await.unwrap();

        assert!(!r.partial);
        assert_eq!(r.levels.len(), 1);
        assert!((audio_seconds(&folder.join(AUDIO)).unwrap() - 4.0).abs() < 0.5);
        assert!(!folder.join(CHECKPOINTS).exists());
        let (title, path): (String, String) = sqlx::query_as("SELECT title, folder_path FROM meetings WHERE id = ?")
            .bind(&r.meeting_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((title.as_str(), path.as_str()), ("Weekly sync", folder.to_str().unwrap()));
        let meta = meta::get_meta(&pool, &r.meeting_id).await.unwrap();
        assert_eq!(meta.platform, "google_meet");
        assert_eq!(meta.attendees[0].email, "guest@example.com");
        let keys = meta::get_call_keys(&pool, &r.meeting_id).await;
        assert_eq!(keys.recording_started_at, Some(started.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)));
        assert!(keys.recording_ended_at.is_some());
        assert_eq!(read_metadata(&folder).unwrap()["status"], "completed");
        // It is now a saved meeting, not an interrupted recording.
        assert!(scan(dir.path(), &Saved::load(&pool).await.unwrap(), "now", None).is_empty());
    }

    #[tokio::test]
    async fn a_torn_last_chunk_is_skipped_and_the_chunks_are_kept() {
        let dir = tempdir().unwrap();
        let pool = pool().await;
        let folder = cut_off(dir.path(), "torn");
        chunk(&folder, 0, 2);
        std::fs::write(folder.join(CHECKPOINTS).join("audio_chunk_001.mp4"), b"half a file").unwrap();

        let r = recover_folder(&pool, &folder, "now").await.unwrap();

        assert!(r.partial);
        assert!(folder.join(AUDIO).exists());
        assert!(folder.join(CHECKPOINTS).join("audio_chunk_001.mp4").exists());
    }

    #[tokio::test]
    async fn nothing_is_removed_when_recovery_fails() {
        let dir = tempdir().unwrap();
        let pool = pool().await;
        let folder = cut_off(dir.path(), "broken");
        let chunk = folder.join(CHECKPOINTS).join("audio_chunk_000.mp4");
        std::fs::write(&chunk, b"not audio").unwrap();

        assert!(recover_folder(&pool, &folder, "now").await.is_err());

        assert!(chunk.exists());
        let meetings: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM meetings").fetch_one(&pool).await.unwrap();
        assert_eq!(meetings.0, 0);
    }
}
