//! AIWAH: HQ Workshop sync for Aiwah Minutes.
//!
//! Every saved meeting is queued in `hq_meeting_sync` and pushed to the Aiwah HQ
//! API in the background:
//! - English and other non-Indic meetings: the local transcript goes to
//!   `POST /v1/meetings/ingest`.
//! - Indic-language meetings (Malayalam, Tamil, Hindi, …): the recording goes to
//!   `POST /v1/meetings/upload-recording`, where HQ transcribes it with Sarvam.
//!   If the HQ server does not support uploads yet (404), we fall back to ingest.
//!
//! Network work never runs on audio threads; it runs on the Tauri async runtime.
//! Transcript content is never logged.

pub mod commands;
pub mod overview;

use crate::state::AppState;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const DEFAULT_BASE_URL: &str = "https://hq-api.aiwahconnect.com";
const SETTINGS_ID: &str = "default";
const MAX_TRANSCRIPT_CHARS: usize = 500_000;
const MAX_UPLOAD_BYTES: u64 = 500 * 1024 * 1024; // HQ limit
const MAX_ATTEMPTS: i64 = 8;
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Language codes (as used by the language picker) routed to Sarvam via HQ.
const INDIC_LANGUAGES: &[&str] = &[
    "ml", "ta", "hi", "te", "kn", "bn", "mr", "gu", "pa", "or", "as", "ur", "sa", "ne",
];

pub fn is_indic_language(language: Option<&str>) -> bool {
    language
        .map(|l| l.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase())
        .map(|l| INDIC_LANGUAGES.contains(&l.as_str()))
        .unwrap_or(false)
}

/// Sarvam/BCP-47 code for an Indic picker code, e.g. "ml" -> "ml-IN".
pub fn sarvam_language_code(language: &str) -> String {
    let base = language.split(['-', '_']).next().unwrap_or(language).to_ascii_lowercase();
    format!("{}-IN", base)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqSettings {
    pub base_url: String,
    pub api_key: Option<String>,
    pub auto_sync: bool,
    pub default_project_id: Option<String>,
    pub user_email: Option<String>,
    pub user_name: Option<String>,
}

impl Default for HqSettings {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: None,
            auto_sync: true,
            default_project_id: None,
            user_email: None,
            user_name: None,
        }
    }
}

impl HqSettings {
    pub fn is_configured(&self) -> bool {
        self.api_key.as_deref().map(|k| !k.trim().is_empty()).unwrap_or(false)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url.trim_end_matches('/'), path)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SyncRecord {
    pub meeting_id: String,
    pub status: String,
    pub mode: Option<String>,
    pub language: Option<String>,
    pub project_id: Option<String>,
    pub lead_id: Option<String>,
    pub hq_meeting_id: Option<String>,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncEvent {
    meeting_id: String,
    status: String,
    hq_meeting_id: Option<String>,
    error: Option<String>,
}

fn now_str() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

// ── Settings storage ───────────────────────────────────────────────────────────

pub async fn load_settings(pool: &SqlitePool) -> Result<HqSettings, String> {
    let row: Option<(String, Option<String>, i64, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT base_url, api_key, auto_sync, default_project_id, user_email, user_name
             FROM hq_settings WHERE id = ?",
        )
        .bind(SETTINGS_ID)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("Failed to read HQ settings: {}", e))?;

    Ok(match row {
        Some((base_url, api_key, auto_sync, default_project_id, user_email, user_name)) => HqSettings {
            base_url: if base_url.trim().is_empty() { DEFAULT_BASE_URL.to_string() } else { base_url },
            // AIWAH: the key lives in the OS credential store; move a legacy DB copy there.
            api_key: {
                let (key, migrated) = crate::autorec::secrets::load(crate::autorec::secrets::HQ_API_KEY, api_key);
                if migrated {
                    let _ = sqlx::query("UPDATE hq_settings SET api_key = NULL WHERE id = ?").bind(SETTINGS_ID).execute(pool).await;
                }
                key
            },
            auto_sync: auto_sync != 0,
            default_project_id,
            user_email,
            user_name,
        },
        None => HqSettings::default(),
    })
}

pub async fn save_settings(pool: &SqlitePool, settings: &HqSettings) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO hq_settings (id, base_url, api_key, auto_sync, default_project_id, user_email, user_name, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
           base_url = excluded.base_url,
           api_key = excluded.api_key,
           auto_sync = excluded.auto_sync,
           default_project_id = excluded.default_project_id,
           user_email = excluded.user_email,
           user_name = excluded.user_name,
           updated_at = excluded.updated_at",
    )
    .bind(SETTINGS_ID)
    .bind(settings.base_url.trim().trim_end_matches('/'))
    .bind(crate::autorec::secrets::stash(
        crate::autorec::secrets::HQ_API_KEY,
        settings.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()),
    ))
    .bind(if settings.auto_sync { 1i64 } else { 0i64 })
    .bind(settings.default_project_id.as_deref().filter(|p| !p.trim().is_empty()))
    .bind(&settings.user_email)
    .bind(&settings.user_name)
    .bind(now_str())
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to save HQ settings: {}", e))?;
    Ok(())
}

// ── Sync queue ─────────────────────────────────────────────────────────────────

pub async fn get_sync_records(pool: &SqlitePool, meeting_ids: &[String]) -> Result<Vec<SyncRecord>, String> {
    let all: Vec<SyncRecord> = sqlx::query_as(
        "SELECT meeting_id, status, mode, language, project_id, lead_id, hq_meeting_id, attempts, last_error, updated_at
         FROM hq_meeting_sync",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to read HQ sync status: {}", e))?;
    if meeting_ids.is_empty() {
        return Ok(all);
    }
    Ok(all.into_iter().filter(|r| meeting_ids.contains(&r.meeting_id)).collect())
}

async fn get_sync_record(pool: &SqlitePool, meeting_id: &str) -> Result<Option<SyncRecord>, String> {
    sqlx::query_as(
        "SELECT meeting_id, status, mode, language, project_id, lead_id, hq_meeting_id, attempts, last_error, updated_at
         FROM hq_meeting_sync WHERE meeting_id = ?",
    )
    .bind(meeting_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("Failed to read HQ sync status: {}", e))
}

/// Queue a meeting for HQ sync (idempotent: an already-synced meeting is left alone
/// unless `force` is set).
pub async fn enqueue(
    pool: &SqlitePool,
    meeting_id: &str,
    language: Option<String>,
    project_id: Option<String>,
    lead_id: Option<String>,
    force: bool,
) -> Result<(), String> {
    if let Some(existing) = get_sync_record(pool, meeting_id).await? {
        if existing.status == "synced" && !force {
            return Ok(());
        }
        sqlx::query(
            "UPDATE hq_meeting_sync SET status = 'pending', attempts = 0, last_error = NULL,
               language = COALESCE(?, language), project_id = COALESCE(?, project_id),
               lead_id = COALESCE(?, lead_id), updated_at = ?
             WHERE meeting_id = ?",
        )
        .bind(&language)
        .bind(&project_id)
        .bind(&lead_id)
        .bind(now_str())
        .bind(meeting_id)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed to queue HQ sync: {}", e))?;
        return Ok(());
    }

    sqlx::query(
        "INSERT INTO hq_meeting_sync (meeting_id, status, language, project_id, lead_id, attempts, updated_at)
         VALUES (?, 'pending', ?, ?, ?, 0, ?)",
    )
    .bind(meeting_id)
    .bind(&language)
    .bind(&project_id)
    .bind(&lead_id)
    .bind(now_str())
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to queue HQ sync: {}", e))?;
    Ok(())
}

async fn mark(
    pool: &SqlitePool,
    meeting_id: &str,
    status: &str,
    mode: Option<&str>,
    hq_meeting_id: Option<&str>,
    error: Option<&str>,
    bump_attempts: bool,
) -> Result<(), String> {
    sqlx::query(
        "UPDATE hq_meeting_sync SET status = ?, mode = COALESCE(?, mode), hq_meeting_id = COALESCE(?, hq_meeting_id),
           last_error = ?, attempts = attempts + ?, updated_at = ?
         WHERE meeting_id = ?",
    )
    .bind(status)
    .bind(mode)
    .bind(hq_meeting_id)
    .bind(error.map(|e| e.chars().take(500).collect::<String>()))
    .bind(if bump_attempts { 1i64 } else { 0i64 })
    .bind(now_str())
    .bind(meeting_id)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to update HQ sync status: {}", e))?;
    Ok(())
}

fn emit<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, status: &str, hq_meeting_id: Option<String>, error: Option<String>) {
    let _ = app.emit(
        "hq-sync-status",
        SyncEvent { meeting_id: meeting_id.to_string(), status: status.to_string(), hq_meeting_id, error },
    );
}

// ── Meeting data ───────────────────────────────────────────────────────────────

struct LocalMeeting {
    title: String,
    created_at: DateTime<Utc>,
    folder_path: Option<String>,
    segments: Vec<LocalSegment>,
}

struct LocalSegment {
    text: String,
    start: Option<f64>,
    end: Option<f64>,
}

async fn load_meeting(pool: &SqlitePool, meeting_id: &str) -> Result<LocalMeeting, String> {
    let meeting: Option<(String, DateTime<Utc>, Option<String>)> =
        sqlx::query_as("SELECT title, created_at, folder_path FROM meetings WHERE id = ?")
            .bind(meeting_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("Failed to read meeting: {}", e))?;
    let (title, created_at, folder_path) = meeting.ok_or_else(|| "Meeting no longer exists locally".to_string())?;

    let rows: Vec<(String, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT transcript, audio_start_time, audio_end_time FROM transcripts
         WHERE meeting_id = ? ORDER BY audio_start_time IS NULL, audio_start_time ASC, timestamp ASC",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to read transcripts: {}", e))?;

    let segments = rows
        .into_iter()
        .filter(|(text, _, _)| !text.trim().is_empty())
        .map(|(text, start, end)| LocalSegment { text: text.trim().to_string(), start, end })
        .collect();

    Ok(LocalMeeting { title, created_at, folder_path, segments })
}

impl LocalMeeting {
    fn duration_seconds(&self) -> f64 {
        self.segments.iter().filter_map(|s| s.end.or(s.start)).fold(0.0, f64::max)
    }

    /// `created_at` is written when the meeting is saved (≈ end of recording).
    fn time_range(&self) -> (String, String) {
        let ended = self.created_at;
        let started = ended - ChronoDuration::milliseconds((self.duration_seconds() * 1000.0) as i64);
        (
            started.to_rfc3339_opts(SecondsFormat::Millis, true),
            ended.to_rfc3339_opts(SecondsFormat::Millis, true),
        )
    }

    fn transcript_text(&self) -> String {
        let mut text = self.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n");
        if text.chars().count() > MAX_TRANSCRIPT_CHARS {
            text = text.chars().take(MAX_TRANSCRIPT_CHARS).collect();
        }
        text
    }

    fn title(&self) -> String {
        let t = self.title.trim();
        let t = if t.is_empty() { "Aiwah Minutes meeting" } else { t };
        t.chars().take(300).collect()
    }
}


// ── HTTP ───────────────────────────────────────────────────────────────────────

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(concat!("AiwahMinutes/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))
}

async fn error_from_response(resp: reqwest::Response) -> String {
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    let message = body
        .get("message")
        .or_else(|| body.get("error").and_then(|e| e.get("message")))
        .or_else(|| body.get("error"))
        .and_then(|m| m.as_str())
        .unwrap_or("request failed");
    match status.as_u16() {
        401 => "HQ rejected the API key (401). Update it in Settings → HQ.".to_string(),
        403 => format!("HQ refused the request (403): {}", message),
        code => format!("HQ error {}: {}", code, message),
    }
}

fn hq_meeting_id_from(body: &serde_json::Value) -> Option<String> {
    body.get("meetingId")
        .or_else(|| body.get("id"))
        .or_else(|| body.get("data").and_then(|d| d.get("meetingId")))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// Result of `GET /v1/me`, used by "Test connection" to label meetings with the user.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HqIdentity {
    pub email: Option<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
}

pub async fn fetch_identity(settings: &HqSettings) -> Result<HqIdentity, String> {
    let key = settings.api_key.as_deref().ok_or("Add your HQ API key first")?;
    let resp = client(Duration::from_secs(20))?
        .get(settings.url("/v1/me"))
        .bearer_auth(key.trim())
        .send()
        .await
        .map_err(|e| format!("Could not reach HQ at {}: {}", settings.base_url, e))?;
    if !resp.status().is_success() {
        return Err(error_from_response(resp).await);
    }
    let body: serde_json::Value = resp.json().await.map_err(|e| format!("Unexpected HQ response: {}", e))?;
    let principal = body.get("principal").cloned().unwrap_or(serde_json::Value::Null);
    let s = |k: &str| principal.get(k).and_then(|v| v.as_str()).map(str::to_string);
    Ok(HqIdentity { email: s("email"), name: s("name").or_else(|| s("displayName")), kind: s("kind") })
}

/// A project or lead a meeting can be tagged with.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HqTarget {
    pub id: String,
    /// "project" | "lead"
    pub kind: &'static str,
    pub label: String,
}

async fn get_json(settings: &HqSettings, path: &str) -> Result<serde_json::Value, String> {
    let key = settings.api_key.as_deref().ok_or("Add your HQ API key first")?;
    let resp = client(Duration::from_secs(20))?
        .get(settings.url(path))
        .bearer_auth(key.trim())
        .send()
        .await
        .map_err(|e| format!("Could not reach HQ at {}: {}", settings.base_url, e))?;
    if !resp.status().is_success() {
        return Err(error_from_response(resp).await);
    }
    resp.json().await.map_err(|e| format!("Unexpected HQ response: {}", e))
}

/// Projects (active ones first) and leads the key can see, for the per-meeting picker.
/// A failure to list leads does not hide the projects, and vice versa.
pub async fn list_targets(settings: &HqSettings) -> Result<Vec<HqTarget>, String> {
    let mut targets: Vec<HqTarget> = Vec::new();
    let projects = get_json(settings, "/v1/projects").await;
    let leads = get_json(settings, "/v1/leads").await;
    if let (Err(e), Err(_)) = (&projects, &leads) {
        return Err(e.clone());
    }
    if let Ok(body) = projects {
        let mut items: Vec<&serde_json::Value> = body.get("items").and_then(|v| v.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
        let done = |p: &serde_json::Value| matches!(p.get("status").and_then(|v| v.as_str()), Some("DONE") | Some("CANCELLED"));
        items.sort_by_key(|p| done(p));
        for p in items {
            if let (Some(id), Some(name)) = (p.get("id").and_then(|v| v.as_str()), p.get("name").and_then(|v| v.as_str())) {
                targets.push(HqTarget { id: id.to_string(), kind: "project", label: name.to_string() });
            }
        }
    }
    if let Ok(body) = leads {
        for l in body.get("leads").and_then(|v| v.as_array()).into_iter().flatten() {
            let id = l.get("id").and_then(|v| v.as_str());
            let name = l.get("projectName").and_then(|v| v.as_str()).or_else(|| l.get("name").and_then(|v| v.as_str()));
            if let (Some(id), Some(name)) = (id, name) {
                let label = match l.get("leadNumber").and_then(|v| v.as_i64()) {
                    Some(n) => format!("AL{} — {}", n, name),
                    None => name.to_string(),
                };
                targets.push(HqTarget { id: id.to_string(), kind: "lead", label });
            }
        }
    }
    Ok(targets)
}

/// AIWAH: what the call watcher, the Google sign-in and the speaker split know about a meeting.
struct CallExtras {
    hq_platform: &'static str,
    /// Calendar attendees other than the user who did not decline: (email, name).
    attendees: Vec<(String, Option<String>)>,
    /// The person recording: the signed-in company Google account (email, name).
    me: (Option<String>, Option<String>),
    /// hiring | discovery | demo | client | internal | other
    meeting_type: Option<String>,
    /// Transcript lines with speaker names, when the mic/call-audio split labelled them.
    lines: Option<Vec<crate::autorec::speakers::Line>>,
    /// Language the transcript is in ("en", "ml", …) and the engine that produced it.
    language: Option<String>,
    engine: Option<String>,
    /// Google Calendar event of the call; HQ uses it to file the meeting under its project.
    calendar_event_id: Option<String>,
    /// Minutes' own id of this meeting, stable across retries and re-syncs.
    client_meeting_id: String,
    /// Calendar identity, room and exact recording times (see `autorec::meta`).
    keys: crate::autorec::meta::CallKeys,
    /// Never combine with teammates' recordings (per meeting, or combining switched off).
    private: bool,
    /// Share (0..1) of the recording with speech on the microphone / on the call audio.
    mic_active_pct: Option<f64>,
    sys_active_pct: Option<f64>,
}

impl CallExtras {
    async fn load(pool: &SqlitePool, meeting_id: &str, meeting: &LocalMeeting) -> Self {
        let meta = crate::autorec::meta::get_meta(pool, meeting_id).await;
        let me = crate::autorec::speakers::me_identity(pool).await;
        let my_email = me.0.clone();
        let (language, engine) = crate::autorec::router::meeting_language(pool, meeting_id).await;
        let keys = crate::autorec::meta::get_call_keys(pool, meeting_id).await;
        let state = crate::autorec::meta::get_hq_call_state(pool, meeting_id).await;
        let combine = crate::autorec::settings::load(pool).await.combine_recordings;
        let lines = crate::autorec::speakers::labelled_lines(pool, meeting_id).await;
        let (mic_active_pct, sys_active_pct) = active_shares(meeting_id, meeting, &keys, lines.as_deref());
        Self {
            hq_platform: meta
                .as_ref()
                .map(|m| crate::autorec::platform::CallPlatform::from_str(&m.platform).hq_platform())
                .unwrap_or("OTHER"),
            attendees: meta
                .as_ref()
                .map(|m| {
                    m.attendees
                        .iter()
                        .filter(|a| !a.is_self && a.email.contains('@'))
                        .filter(|a| my_email.as_deref().map(|e| !a.email.eq_ignore_ascii_case(e)).unwrap_or(true))
                        .filter(|a| a.response.as_deref() != Some("declined"))
                        .map(|a| (a.email.clone(), a.name.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            me,
            meeting_type: meta.as_ref().map(|m| m.meeting_type.clone()),
            lines,
            language,
            engine,
            calendar_event_id: meta.as_ref().and_then(|m| m.calendar_event_id.clone()).filter(|id| !id.is_empty()),
            client_meeting_id: meeting_id.to_string(),
            keys,
            private: state.private || !combine,
            mic_active_pct,
            sys_active_pct,
        }
    }

    /// Everyone on the meeting: the person recording first (their Google account, so HQ links the
    /// meeting to their CRM user and shows it to them), then the HQ key's own user if it has an
    /// email, then the calendar guests. Names are omitted rather than sent as null.
    fn people(&self, settings: &HqSettings) -> Vec<serde_json::Value> {
        let mut people = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut add = |email: Option<&str>, name: Option<&str>| {
            let Some(email) = email.map(str::trim).filter(|e| e.contains('@')) else { return };
            if !seen.insert(email.to_lowercase()) {
                return;
            }
            let mut v = serde_json::json!({ "email": email });
            if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
                v["name"] = serde_json::json!(n.chars().take(200).collect::<String>());
            }
            people.push(v);
        };
        add(self.me.0.as_deref(), self.me.1.as_deref());
        add(settings.user_email.as_deref(), settings.user_name.as_deref());
        for (email, name) in &self.attendees {
            add(Some(email), name.as_deref());
        }
        people
    }

    /// The company domain, for telling guests from colleagues.
    fn own_domain(&self, settings: &HqSettings) -> Option<String> {
        self.me
            .0
            .as_deref()
            .or(settings.user_email.as_deref())
            .and_then(|e| e.rsplit_once('@'))
            .map(|(_, d)| d.to_lowercase())
    }
}

/// True if `needle` appears in `hay` as its own token (e.g. "al111" but not "al1110").
fn contains_token(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = hay[..start].chars().next_back().map(|c| !c.is_alphanumeric()).unwrap_or(true);
        let after_ok = hay[end..].chars().next().map(|c| !c.is_alphanumeric()).unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// AIWAH: match a meeting to an HQ lead (attendee email, or "AL<n>" in the title)
/// or project (project name in the title). Returns (project_id, lead_id).
async fn auto_link(settings: &HqSettings, title: &str, extras: &CallExtras) -> (Option<String>, Option<String>) {
    let own_domain = extras.own_domain(settings);
    let external: Vec<String> = extras
        .attendees
        .iter()
        .map(|(e, _)| e.trim().to_lowercase())
        .filter(|e| own_domain.as_deref().map(|d| !e.ends_with(&format!("@{}", d))).unwrap_or(true))
        .collect();
    let title_l = title.to_lowercase();
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);

    if let Ok(body) = get_json(settings, "/v1/leads").await {
        let leads = body.get("leads").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for l in &leads {
            if let (Some(id), Some(email)) = (text(l, "id"), text(l, "email")) {
                if external.iter().any(|e| *e == email.trim().to_lowercase()) {
                    return (None, Some(id));
                }
            }
        }
        for l in &leads {
            if let (Some(id), Some(n)) = (text(l, "id"), l.get("leadNumber").and_then(|v| v.as_i64())) {
                if contains_token(&title_l, &format!("al{}", n)) {
                    return (None, Some(id));
                }
            }
        }
    }
    if let Ok(body) = get_json(settings, "/v1/projects").await {
        for p in body.get("items").and_then(|v| v.as_array()).into_iter().flatten() {
            if matches!(p.get("status").and_then(|v| v.as_str()), Some("DONE") | Some("CANCELLED")) {
                continue;
            }
            if let (Some(id), Some(name)) = (text(p, "id"), text(p, "name")) {
                let core = name.split(" (").next().unwrap_or(&name).trim().to_lowercase();
                if core.chars().count() >= 5 && title_l.contains(&core) {
                    return (Some(id), None);
                }
            }
        }
    }
    (None, None)
}

/// What HQ answered about duplicate recordings (all optional; older servers send none of it).
#[derive(Debug, Clone, Default, PartialEq)]
struct Dedupe {
    recording_id: Option<String>,
    /// true: this recording joined an existing meeting of the same call.
    matched: Option<bool>,
    recordings_count: Option<i64>,
    /// conference | calendar | fuzzy
    match_method: Option<String>,
}

fn dedupe_from(body: &serde_json::Value) -> Dedupe {
    let get = |k: &str| body.get(k).or_else(|| body.get("data").and_then(|d| d.get(k)));
    Dedupe {
        recording_id: get("recordingId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string),
        matched: get("matched").and_then(|v| v.as_bool()),
        recordings_count: get("recordingsCount").and_then(|v| v.as_i64()),
        match_method: get("matchMethod").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string),
    }
}

enum PushOutcome {
    Synced { mode: &'static str, hq_meeting_id: Option<String>, dedupe: Dedupe },
    UploadUnsupported,
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn ms_str(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Exact recording start and stop (laptop clock) when known, else the saved-time estimate.
fn recording_times(meeting: &LocalMeeting, keys: &crate::autorec::meta::CallKeys) -> (String, String) {
    match (&keys.recording_started_at, &keys.recording_ended_at) {
        (Some(s), Some(e)) => (s.clone(), e.clone()),
        _ => meeting.time_range(),
    }
}

fn recording_seconds(meeting: &LocalMeeting, keys: &crate::autorec::meta::CallKeys) -> f64 {
    let parse = |s: &Option<String>| s.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok());
    match (parse(&keys.recording_started_at), parse(&keys.recording_ended_at)) {
        (Some(s), Some(e)) if e > s => (e - s).num_milliseconds() as f64 / 1000.0,
        _ => meeting.duration_seconds(),
    }
}

/// Speech share of each side (microphone, call audio): from the loudness timeline while the app
/// still has it, else from the labelled lines. `None` for both when neither is known.
fn active_shares(
    meeting_id: &str,
    meeting: &LocalMeeting,
    keys: &crate::autorec::meta::CallKeys,
    lines: Option<&[crate::autorec::speakers::Line]>,
) -> (Option<f64>, Option<f64>) {
    use crate::autorec::speakers;
    let pair = speakers::active_pct(&recall_timeline(meeting_id))
        .or_else(|| lines.and_then(|l| speakers::lines_active_pct(l, recording_seconds(meeting, keys))));
    match pair {
        Some((mic, sys)) => (Some(round3(mic)), Some(round3(sys))),
        None => (None, None),
    }
}

/// `Idempotency-Key` of an ingest: the same body replays; any change (new text, made private,
/// a new link) goes through. The send time is left out.
fn idempotency_key(client_meeting_id: &str, body: &serde_json::Value) -> String {
    let mut stable = body.clone();
    if let Some(r) = stable.get_mut("recording").and_then(|r| r.as_object_mut()) {
        r.remove("clientSentAt");
    }
    let hash = crate::autorec::calendar::sha256(stable.to_string().as_bytes());
    let hex: String = hash.iter().take(6).map(|b| format!("{:02x}", b)).collect();
    format!("minutes-{}-{}", client_meeting_id, hex)
}

/// The person recording: the signed-in Google account, else the HQ key's own user.
fn recorder(settings: &HqSettings, extras: &CallExtras) -> Option<(String, Option<String>)> {
    let valid = |e: &Option<String>| e.as_deref().map(str::trim).filter(|e| e.contains('@')).map(str::to_string);
    let (email, name) = match valid(&extras.me.0) {
        Some(e) => (e, extras.me.1.clone()),
        None => (valid(&settings.user_email)?, settings.user_name.clone()),
    };
    let name = name.map(|n| n.trim().chars().take(200).collect::<String>()).filter(|n| !n.is_empty());
    Some((email, name))
}

/// The body of `POST /v1/meetings/ingest`. Everything new is additive: a server that does not
/// know `recorder`, `calendar`, `conference` or `recording` ignores them.
fn build_ingest_body(
    settings: &HqSettings,
    meeting: &LocalMeeting,
    project_id: Option<&str>,
    lead_id: Option<&str>,
    extras: &CallExtras,
    auto_linked: bool,
    now: DateTime<Utc>,
) -> Result<serde_json::Value, String> {
    // AIWAH: with speaker labels, the transcript reads "Name: text" and every segment carries
    // its speaker and its side (me = microphone, them = call audio), so HQ shows who said what.
    let (transcript, segments): (String, Vec<serde_json::Value>) = match &extras.lines {
        Some(lines) if !lines.is_empty() => {
            let mut text = crate::autorec::speakers::render_paragraphs(lines);
            if text.chars().count() > MAX_TRANSCRIPT_CHARS {
                text = text.chars().take(MAX_TRANSCRIPT_CHARS).collect();
            }
            let segs = lines
                .iter()
                .map(|l| {
                    let mut v = serde_json::json!({ "text": l.text });
                    if let Some(s) = &l.speaker { v["speaker"] = serde_json::json!(s); }
                    if let Some(side) = l.side { v["side"] = serde_json::json!(side.as_str()); }
                    if let Some(start) = l.start { v["startMs"] = serde_json::json!((start * 1000.0).round()); }
                    if let Some(end) = l.end { v["endMs"] = serde_json::json!((end * 1000.0).round()); }
                    v
                })
                .collect();
            (text, segs)
        }
        _ => (
            meeting.transcript_text(),
            meeting
                .segments
                .iter()
                .map(|s| {
                    let mut v = serde_json::json!({ "text": s.text });
                    if let Some(start) = s.start { v["startMs"] = serde_json::json!((start * 1000.0).round()); }
                    if let Some(end) = s.end { v["endMs"] = serde_json::json!((end * 1000.0).round()); }
                    v
                })
                .collect(),
        ),
    };
    if transcript.trim().is_empty() {
        return Err("Meeting has no transcript text to sync".to_string());
    }
    let (started_at, ended_at) = recording_times(meeting, &extras.keys);

    let mut body = serde_json::json!({
        "title": meeting.title(),
        "transcript": transcript,
        "platform": extras.hq_platform,
        "segments": segments,
        "startedAt": started_at,
        "endedAt": ended_at,
        "source": "aiwah-minutes-desktop",
        "transcriptionEngine": "ON_DEVICE",
    });
    let people = extras.people(settings);
    if !people.is_empty() { body["attendees"] = serde_json::json!(people); }
    if let Some(t) = &extras.meeting_type { body["meetingType"] = serde_json::json!(t); }
    if let Some(id) = &extras.calendar_event_id { body["calendarEventId"] = serde_json::json!(id); }
    if let Some(u) = &extras.keys.meeting_url { body["meetingUrl"] = serde_json::json!(u); }
    if let Some(o) = &extras.keys.organizer_email { body["organizerEmail"] = serde_json::json!(o); }
    if let Some(lang) = extras.language.as_deref().filter(|l| !l.is_empty()) {
        // Sarvam writes Indian-language meetings in English, so the transcript is English.
        let english = lang == "en" || extras.engine.as_deref() == Some(crate::autorec::router::ENGINE_SARVAM);
        body["language"] = serde_json::json!(if english { "en".to_string() } else { sarvam_language_code(lang) });
    }
    if let Some(p) = project_id { body["projectId"] = serde_json::json!(p); }
    if let Some(l) = lead_id { body["leadId"] = serde_json::json!(l); }
    if project_id.is_some() || lead_id.is_some() {
        body["autoLinked"] = serde_json::json!(auto_linked);
    }

    // AIWAH: keys that let HQ recognise the same call recorded by several teammates.
    if let Some((email, name)) = recorder(settings, extras) {
        body["recorder"] = serde_json::json!({ "email": email });
        if let Some(n) = name { body["recorder"]["name"] = serde_json::json!(n); }
    }
    if let Some(event_id) = &extras.calendar_event_id {
        let mut cal = serde_json::json!({ "eventId": event_id });
        if let Some(v) = &extras.keys.ical_uid { cal["iCalUid"] = serde_json::json!(v); }
        if let Some(v) = &extras.keys.instance_start { cal["instanceStart"] = serde_json::json!(v); }
        if let Some(v) = &extras.keys.meeting_url { cal["meetingUrl"] = serde_json::json!(v); }
        if let Some(v) = &extras.keys.organizer_email { cal["organizerEmail"] = serde_json::json!(v); }
        body["calendar"] = cal;
    }
    let mut conference = serde_json::json!({ "platform": extras.hq_platform });
    if let Some(code) = &extras.keys.conference_code { conference["code"] = serde_json::json!(code); }
    body["conference"] = conference;
    let mut recording = serde_json::json!({
        "clientMeetingId": extras.client_meeting_id,
        "startedAt": started_at,
        "endedAt": ended_at,
        "clientSentAt": ms_str(now),
        "private": extras.private,
    });
    if let Some(v) = extras.mic_active_pct { recording["micActivePct"] = serde_json::json!(v); }
    if let Some(v) = extras.sys_active_pct { recording["sysActivePct"] = serde_json::json!(v); }
    body["recording"] = recording;
    Ok(body)
}

async fn push_ingest(
    settings: &HqSettings,
    meeting: &LocalMeeting,
    project_id: Option<&str>,
    lead_id: Option<&str>,
    extras: &CallExtras,
    auto_linked: bool,
) -> Result<PushOutcome, String> {
    let body = build_ingest_body(settings, meeting, project_id, lead_id, extras, auto_linked, Utc::now())?;
    let key = idempotency_key(&extras.client_meeting_id, &body);

    let resp = client(Duration::from_secs(60))?
        .post(settings.url("/v1/meetings/ingest"))
        .bearer_auth(settings.api_key.as_deref().unwrap_or_default().trim())
        .header("Idempotency-Key", key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Could not reach HQ: {}", e))?;
    if !resp.status().is_success() {
        return Err(error_from_response(resp).await);
    }
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    Ok(PushOutcome::Synced { mode: "ingest", hq_meeting_id: hq_meeting_id_from(&body), dedupe: dedupe_from(&body) })
}

fn find_recording(folder: Option<&str>) -> Option<PathBuf> {
    let folder = Path::new(folder?);
    crate::audio::retranscription::find_audio_file(folder).ok()
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mp4") | Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") => "audio/ogg",
        Some("webm") => "audio/webm",
        _ => "audio/mp4", // Meetily records AAC in an MP4 container
    }
}

/// The query of `POST /v1/meetings/upload-recording` (the audio is the body).
fn build_upload_query(
    settings: &HqSettings,
    meeting: &LocalMeeting,
    language: &str,
    project_id: Option<&str>,
    extras: &CallExtras,
    auto_linked: bool,
    now: DateTime<Utc>,
) -> Vec<(&'static str, String)> {
    let (started_at, ended_at) = recording_times(meeting, &extras.keys);
    let mut query: Vec<(&'static str, String)> = vec![
        ("title", meeting.title()),
        ("language", sarvam_language_code(language)),
        ("startedAt", started_at.clone()),
        ("endedAt", ended_at.clone()),
        ("source", "aiwah-minutes-desktop".to_string()),
    ];
    if let Some(p) = project_id {
        query.push(("projectId", p.to_string()));
        query.push(("autoLinked", auto_linked.to_string()));
    }
    query.push(("platform", extras.hq_platform.to_string()));
    if let Some(t) = &extras.meeting_type { query.push(("meetingType", t.clone())); }
    if let Some(id) = &extras.calendar_event_id { query.push(("calendarEventId", id.clone())); }
    if let Some(u) = &extras.keys.meeting_url { query.push(("meetingUrl", u.clone())); }
    if let Some(o) = &extras.keys.organizer_email { query.push(("organizerEmail", o.clone())); }
    let people = extras.people(settings);
    if !people.is_empty() { query.push(("attendees", serde_json::json!(people).to_string())); }

    // AIWAH: keys that let HQ recognise the same call recorded by several teammates.
    if let Some((email, name)) = recorder(settings, extras) {
        query.push(("recorderEmail", email));
        if let Some(n) = name { query.push(("recorderName", n)); }
    }
    if extras.calendar_event_id.is_some() {
        if let Some(v) = &extras.keys.ical_uid { query.push(("iCalUid", v.clone())); }
        if let Some(v) = &extras.keys.instance_start { query.push(("instanceStart", v.clone())); }
    }
    if let Some(c) = &extras.keys.conference_code { query.push(("conferenceCode", c.clone())); }
    query.push(("clientMeetingId", extras.client_meeting_id.clone()));
    query.push(("recordingStartedAt", started_at));
    query.push(("recordingEndedAt", ended_at));
    query.push(("clientSentAt", ms_str(now)));
    if let Some(v) = extras.mic_active_pct { query.push(("micActivePct", v.to_string())); }
    if let Some(v) = extras.sys_active_pct { query.push(("sysActivePct", v.to_string())); }
    query.push(("private", extras.private.to_string()));
    query
}

async fn push_upload(
    settings: &HqSettings,
    meeting: &LocalMeeting,
    recording: &Path,
    language: &str,
    project_id: Option<&str>,
    extras: &CallExtras,
    auto_linked: bool,
) -> Result<PushOutcome, String> {
    let size = tokio::fs::metadata(recording).await.map_err(|e| format!("Recording not readable: {}", e))?.len();
    if size == 0 {
        return Err("Recording file is empty".to_string());
    }
    if size > MAX_UPLOAD_BYTES {
        return Err("Recording is larger than 500 MB; HQ cannot accept it".to_string());
    }
    let bytes = tokio::fs::read(recording).await.map_err(|e| format!("Recording not readable: {}", e))?;

    // Contract (HQ): raw audio body with an audio/* Content-Type; metadata in the query.
    let query = build_upload_query(settings, meeting, language, project_id, extras, auto_linked, Utc::now());

    let resp = client(Duration::from_secs(30 * 60))?
        .post(settings.url("/v1/meetings/upload-recording"))
        .bearer_auth(settings.api_key.as_deref().unwrap_or_default().trim())
        .query(&query)
        .header(reqwest::header::CONTENT_TYPE, mime_for(recording))
        .body(bytes)
        .send()
        .await
        .map_err(|e| format!("Could not upload recording to HQ: {}", e))?;
    if resp.status().as_u16() == 404 || resp.status().as_u16() == 405 {
        return Ok(PushOutcome::UploadUnsupported);
    }
    if !resp.status().is_success() {
        return Err(error_from_response(resp).await);
    }
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    Ok(PushOutcome::Synced { mode: "upload", hq_meeting_id: hq_meeting_id_from(&body), dedupe: dedupe_from(&body) })
}

/// Push one queued meeting. Returns the new status.
pub async fn process_meeting<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool, meeting_id: &str) -> Result<String, String> {
    let settings = load_settings(pool).await?;
    if !settings.is_configured() {
        return Ok("pending".to_string()); // waits until the user adds a key
    }
    let record = match get_sync_record(pool, meeting_id).await? {
        Some(r) => r,
        None => return Ok("missing".to_string()),
    };
    if record.status == "synced" {
        return Ok(record.status);
    }

    emit(app, meeting_id, "syncing", None, None);
    let meeting = match load_meeting(pool, meeting_id).await {
        Ok(m) => m,
        Err(e) => {
            mark(pool, meeting_id, "skipped", None, None, Some(&e), false).await?;
            emit(app, meeting_id, "skipped", None, Some(e));
            return Ok("skipped".to_string());
        }
    };
    // AIWAH: platform, Google account, calendar guests, speaker labels and transcript language;
    // auto-link to an HQ lead/project when the user did not pick one.
    let extras = CallExtras::load(pool, meeting_id, &meeting).await;
    let (mut project_id, mut lead_id) = (record.project_id.clone(), record.lead_id.clone());
    let mut auto_linked = false;
    if project_id.is_none() && lead_id.is_none() {
        let (p, l) = auto_link(&settings, &meeting.title(), &extras).await;
        if p.is_some() || l.is_some() {
            log::info!("Auto-linked meeting to an HQ {}", if l.is_some() { "lead" } else { "project" });
            auto_linked = true;
        }
        project_id = p;
        lead_id = l;
    }
    let project_id = project_id.or_else(|| settings.default_project_id.clone());
    let language = extras.language.clone().or_else(|| record.language.clone());
    // Every meeting is transcribed by the app after the call (Cohere, or Sarvam for Indian
    // languages, in English), so it goes in as a transcript with speakers and audio. Only a
    // meeting from before that (no engine recorded) in an Indian language is transcribed by HQ.
    let transcribed_by_app = extras.engine.is_some();

    let outcome = if is_indic_language(language.as_deref()) && !transcribed_by_app {
        match find_recording(meeting.folder_path.as_deref()) {
            Some(recording) => {
                let lang = language.as_deref().unwrap_or("ml");
                match push_upload(&settings, &meeting, &recording, lang, project_id.as_deref(), &extras, auto_linked).await {
                    Ok(PushOutcome::UploadUnsupported) => {
                        log::warn!("HQ does not accept recording uploads yet; falling back to transcript ingest");
                        push_ingest(&settings, &meeting, project_id.as_deref(), lead_id.as_deref(), &extras, auto_linked).await
                    }
                    other => other,
                }
            }
            None => {
                log::warn!("Indic meeting has no recording file; syncing local transcript instead");
                push_ingest(&settings, &meeting, project_id.as_deref(), lead_id.as_deref(), &extras, auto_linked).await
            }
        }
    } else {
        push_ingest(&settings, &meeting, project_id.as_deref(), lead_id.as_deref(), &extras, auto_linked).await
    };

    match outcome {
        Ok(PushOutcome::Synced { mode, hq_meeting_id, dedupe }) => {
            mark(pool, meeting_id, "synced", Some(mode), hq_meeting_id.as_deref(), None, true).await?;
            log::info!("Meeting synced to HQ (mode={}, joined a teammate's meeting={:?})", mode, dedupe.matched);
            // AIWAH: remember whether HQ joined this recording to a teammate's meeting.
            if let Err(e) = crate::autorec::meta::save_hq_result(
                pool,
                meeting_id,
                dedupe.recording_id.as_deref(),
                dedupe.matched,
                dedupe.recordings_count,
                dedupe.match_method.as_deref(),
            )
            .await
            {
                log::warn!("Could not save HQ's answer about duplicate recordings: {}", e);
            }
            // The upload route already stored the audio in HQ; after an ingest, attach it now.
            let audio_done = if mode == "upload" {
                set_audio_status(pool, meeting_id, "attached").await;
                true
            } else {
                set_audio_status(pool, meeting_id, "pending").await;
                attach_recording(pool, &settings, meeting_id).await
            };
            if audio_done {
                delete_audio_if_requested(pool, meeting.folder_path.as_deref()).await;
            }
            emit(app, meeting_id, "synced", hq_meeting_id, None);
            Ok("synced".to_string())
        }
        Ok(PushOutcome::UploadUnsupported) => unreachable!("handled above"),
        Err(e) => {
            let status = if record.attempts + 1 >= MAX_ATTEMPTS { "failed" } else { "pending" };
            mark(pool, meeting_id, status, None, None, Some(&e), true).await?;
            log::warn!("HQ sync attempt failed (status={})", status);
            emit(app, meeting_id, if status == "failed" { "failed" } else { "retrying" }, None, Some(e.clone()));
            Err(e)
        }
    }
}

// ── Recording audio in HQ ──────────────────────────────────────────────────────

/// Give up attaching audio after this many tries (about 2 days at the 5-minute retry loop
/// while the HQ endpoint is not deployed yet).
const MAX_AUDIO_ATTEMPTS: i64 = 600;

async fn set_audio_status(pool: &SqlitePool, meeting_id: &str, status: &str) {
    let _ = sqlx::query("UPDATE hq_meeting_sync SET audio_status = ?, updated_at = ? WHERE meeting_id = ?")
        .bind(status)
        .bind(now_str())
        .bind(meeting_id)
        .execute(pool)
        .await;
}

async fn delete_audio_if_requested(pool: &SqlitePool, folder: Option<&str>) {
    if !crate::autorec::settings::load(pool).await.delete_audio_after_sync {
        return;
    }
    if let Some(path) = find_recording(folder) {
        match tokio::fs::remove_file(&path).await {
            Ok(()) => log::info!("Deleted local audio after HQ sync (privacy setting)"),
            Err(e) => log::warn!("Could not delete local audio after sync: {}", e),
        }
    }
}

enum AttachOutcome {
    Attached,
    /// HQ does not have the endpoint yet (404/405): keep the audio queued.
    Unsupported,
    NoRecording,
}

/// `PUT /v1/meetings/:id/recording`: raw audio body; stores the audio on the HQ meeting
/// without re-transcribing it.
async fn push_recording(settings: &HqSettings, hq_meeting_id: &str, hq_recording_id: Option<&str>, recording: &Path, duration_secs: Option<f64>) -> Result<AttachOutcome, String> {
    let size = tokio::fs::metadata(recording).await.map_err(|e| format!("Recording not readable: {}", e))?.len();
    if size == 0 {
        return Ok(AttachOutcome::NoRecording);
    }
    if size > MAX_UPLOAD_BYTES {
        return Err("Recording is larger than 500 MB; HQ cannot accept it".to_string());
    }
    let bytes = tokio::fs::read(recording).await.map_err(|e| format!("Recording not readable: {}", e))?;
    let mut query: Vec<(&str, String)> = Vec::new();
    if let Some(d) = duration_secs.filter(|d| *d > 0.0) {
        query.push(("durationSeconds", (d.round() as i64).to_string()));
    }
    // AIWAH: in a meeting several teammates recorded, each recording keeps its own audio.
    if let Some(r) = hq_recording_id.filter(|r| !r.is_empty()) {
        query.push(("recordingId", r.to_string()));
    }
    let resp = client(Duration::from_secs(30 * 60))?
        .put(settings.url(&format!("/v1/meetings/{}/recording", hq_meeting_id)))
        .bearer_auth(settings.api_key.as_deref().unwrap_or_default().trim())
        .query(&query)
        .header(reqwest::header::CONTENT_TYPE, mime_for(recording))
        .body(bytes)
        .send()
        .await
        .map_err(|e| format!("Could not upload recording to HQ: {}", e))?;
    match resp.status().as_u16() {
        // Endpoint not deployed yet (or meeting gone): nothing was stored, retry later.
        404 | 405 => Ok(AttachOutcome::Unsupported),
        s if (200..300).contains(&s) => Ok(AttachOutcome::Attached),
        _ => Err(error_from_response(resp).await),
    }
}

/// Attach the local recording to the already-synced HQ meeting. Returns true when the audio is
/// in HQ (or there is no audio to send), so local cleanup may run.
async fn attach_recording(pool: &SqlitePool, settings: &HqSettings, meeting_id: &str) -> bool {
    let Ok(Some(record)) = get_sync_record(pool, meeting_id).await else { return false };
    let Some(hq_id) = record.hq_meeting_id.clone() else {
        set_audio_status(pool, meeting_id, "none").await;
        return false;
    };
    let Ok(meeting) = load_meeting(pool, meeting_id).await else { return false };
    let Some(recording) = find_recording(meeting.folder_path.as_deref()) else {
        set_audio_status(pool, meeting_id, "none").await;
        return true;
    };
    let _ = sqlx::query("UPDATE hq_meeting_sync SET audio_attempts = COALESCE(audio_attempts, 0) + 1 WHERE meeting_id = ?")
        .bind(meeting_id)
        .execute(pool)
        .await;
    let hq_recording_id = crate::autorec::meta::get_hq_call_state(pool, meeting_id).await.hq_recording_id;
    match push_recording(settings, &hq_id, hq_recording_id.as_deref(), &recording, Some(meeting.duration_seconds())).await {
        Ok(AttachOutcome::Attached) => {
            log::info!("Recording attached to the HQ meeting");
            set_audio_status(pool, meeting_id, "attached").await;
            true
        }
        Ok(AttachOutcome::NoRecording) => {
            set_audio_status(pool, meeting_id, "none").await;
            true
        }
        Ok(AttachOutcome::Unsupported) => {
            log::info!("HQ cannot store meeting audio yet; will retry");
            false
        }
        Err(e) => {
            log::warn!("Attaching the recording to HQ failed: {}", e);
            false
        }
    }
}

/// Retry audio for synced meetings whose recording is not in HQ yet.
async fn process_pending_audio(pool: &SqlitePool, settings: &HqSettings) {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT s.meeting_id, m.folder_path FROM hq_meeting_sync s JOIN meetings m ON m.id = s.meeting_id
         WHERE s.status = 'synced' AND s.audio_status = 'pending' AND COALESCE(s.audio_attempts, 0) < ?
         ORDER BY s.updated_at ASC LIMIT 5",
    )
    .bind(MAX_AUDIO_ATTEMPTS)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for (meeting_id, folder) in rows {
        if attach_recording(pool, settings, &meeting_id).await {
            delete_audio_if_requested(pool, folder.as_deref()).await;
        }
    }
}

pub async fn process_pending<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool) -> Result<usize, String> {
    let settings = load_settings(pool).await?;
    if !settings.is_configured() || !settings.auto_sync {
        return Ok(0);
    }
    let pending: Vec<(String,)> = sqlx::query_as(
        "SELECT meeting_id FROM hq_meeting_sync WHERE status = 'pending' ORDER BY updated_at ASC LIMIT 20",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to read HQ sync queue: {}", e))?;
    let mut synced = 0;
    for (meeting_id,) in pending {
        if let Ok(s) = process_meeting(app, pool, &meeting_id).await {
            if s == "synced" { synced += 1; }
        }
    }
    process_pending_audio(pool, &settings).await;
    Ok(synced)
}

// ── Hooks ──────────────────────────────────────────────────────────────────────

/// The me/them loudness timelines of the last few recordings, kept so a Retry in the same
/// session still labels who spoke (the timeline is only collected while recording).
static TIMELINES: std::sync::Mutex<Vec<(String, Vec<crate::autorec::speakers::Window>)>> = std::sync::Mutex::new(Vec::new());

fn remember_timeline(meeting_id: &str, timeline: &[crate::autorec::speakers::Window]) {
    if let Ok(mut t) = TIMELINES.lock() {
        t.retain(|(id, _)| id != meeting_id);
        t.push((meeting_id.to_string(), timeline.to_vec()));
        if t.len() > 4 {
            t.remove(0);
        }
    }
}

fn recall_timeline(meeting_id: &str) -> Vec<crate::autorec::speakers::Window> {
    TIMELINES
        .lock()
        .ok()
        .and_then(|t| t.iter().find(|(id, _)| id == meeting_id).map(|(_, w)| w.clone()))
        .unwrap_or_default()
}

/// AIWAH hook: called right after a meeting is saved. Never fails the save.
///
/// Nothing is transcribed during a call. From here, in the background and whether or not the
/// meeting page is open: transcribe the saved audio, label who spoke, write the summary, then
/// queue the meeting for HQ.
pub fn on_meeting_saved<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) {
    let app = app.clone();
    let meeting_id = meeting_id.to_string();
    let language = crate::get_language_preference_internal();
    // AIWAH: the me/them loudness timeline of the recording that just ended, and a "pending"
    // routing state the meeting page can see before the async work below starts.
    let timeline = crate::autorec::speakers::take();
    let span = crate::autorec::meta::take_span();
    log::info!("Recording levels: {}", crate::autorec::speakers::levels_summary(&timeline));
    remember_timeline(&meeting_id, &timeline);
    crate::autorec::router::begin(&app, &meeting_id);
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<AppState>() else { return };
        let pool = state.db_manager.pool().clone();
        // AIWAH: remember platform / calendar event / meeting type for folders and HQ.
        let self_email = crate::autorec::speakers::me_identity(&pool)
            .await
            .0
            .or(load_settings(&pool).await.ok().and_then(|s| s.user_email));
        crate::autorec::meta::persist_for_meeting(&pool, &meeting_id, self_email.as_deref(), span).await;
        let title: Option<String> = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
            .bind(&meeting_id)
            .fetch_optional(&pool)
            .await
            .ok()
            .flatten()
            .map(|(t,)| t);
        crate::autorec::watcher::on_meeting_saved(&app, &meeting_id, title);
        finish_saved_meeting(&app, &pool, &meeting_id, timeline, language).await;
    });
}

/// A recording interrupted by a quit or crash is now a meeting: the same chain as after a call.
/// Its call details are already stored, and the live recording's state is left alone.
pub fn on_meeting_recovered<R: Runtime>(app: &AppHandle<R>, meeting_id: &str, timeline: Vec<crate::autorec::speakers::Window>) {
    remember_timeline(meeting_id, &timeline);
    retry_transcription(app, meeting_id);
}

/// Transcribe a meeting's saved audio again after a failure; summary and HQ sync follow.
pub fn retry_transcription<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) {
    let app = app.clone();
    let meeting_id = meeting_id.to_string();
    let language = crate::get_language_preference_internal();
    crate::autorec::router::begin(&app, &meeting_id);
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<AppState>() else { return };
        let pool = state.db_manager.pool().clone();
        let timeline = recall_timeline(&meeting_id);
        finish_saved_meeting(&app, &pool, &meeting_id, timeline, language).await;
    });
}

/// The after-call chain: transcript, speaker labels, summary, HQ. On a failed transcript it
/// stops (audio kept, the meeting page shows the error and Retry); the HQ sync waits for a
/// transcript, so nothing empty is sent.
async fn finish_saved_meeting<R: Runtime>(
    app: &AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    timeline: Vec<crate::autorec::speakers::Window>,
    language: Option<String>,
) {
    let transcribed = match crate::autorec::router::transcribe(app, pool, meeting_id, timeline.clone()).await {
        Ok(t) => t,
        Err(_) => return,
    };
    if !transcribed.empty {
        crate::autorec::speakers::persist_for_meeting(pool, meeting_id, &timeline).await;
        // Started before the page is told "done", so it finds the summary already running.
        if crate::autorec::settings::load_cached(pool).await.auto_summary {
            if let Err(e) = crate::summary::commands::start_auto_summary(app.clone(), pool, meeting_id).await {
                log::warn!("Could not start the summary after the call: {}", e);
            }
        }
    }
    crate::autorec::router::complete(app, pool, meeting_id, &transcribed).await;
    if transcribed.empty {
        return;
    }
    if let Err(e) = enqueue(pool, meeting_id, language, None, None, false).await {
        log::warn!("Could not queue meeting for HQ sync: {}", e);
        return;
    }
    match load_settings(pool).await {
        Ok(s) if s.is_configured() && s.auto_sync => {
            let _ = process_meeting(app, pool, meeting_id).await;
        }
        _ => emit(app, meeting_id, "pending", None, None),
    }
}

/// Background retry loop for queued meetings (offline / HQ down / key missing).
pub fn start_background_sync<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Give onboarding / DB setup time to finish.
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            if let Some(state) = app.try_state::<AppState>() {
                let pool = state.db_manager.pool().clone();
                if let Err(e) = process_pending(&app, &pool).await {
                    log::warn!("HQ background sync skipped: {}", e);
                }
            }
            tokio::time::sleep(RETRY_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indic_detection() {
        assert!(is_indic_language(Some("ml")));
        assert!(is_indic_language(Some("ta-IN")));
        assert!(is_indic_language(Some("HI")));
        assert!(!is_indic_language(Some("en")));
        assert!(!is_indic_language(Some("auto")));
        assert!(!is_indic_language(Some("auto-translate")));
        assert!(!is_indic_language(None));
    }

    #[test]
    fn sarvam_codes() {
        assert_eq!(sarvam_language_code("ml"), "ml-IN");
        assert_eq!(sarvam_language_code("ta-IN"), "ta-IN");
    }

    #[test]
    fn meeting_id_parsing() {
        assert_eq!(hq_meeting_id_from(&serde_json::json!({"meetingId": "m1"})).as_deref(), Some("m1"));
        assert_eq!(hq_meeting_id_from(&serde_json::json!({"data": {"meetingId": "m2"}})).as_deref(), Some("m2"));
        assert_eq!(hq_meeting_id_from(&serde_json::json!({})), None);
    }

    // ── Duplicate-recording keys ────────────────────────────────────────────────

    use crate::autorec::meta::CallKeys;
    use crate::autorec::speakers::{Line, Side};
    use chrono::TimeZone;

    fn line(id: &str, speaker: &str, side: Option<Side>, text: &str, start: f64, end: f64) -> Line {
        Line { id: id.into(), speaker: Some(speaker.into()), side, text: text.into(), start: Some(start), end: Some(end) }
    }

    fn meeting() -> LocalMeeting {
        LocalMeeting {
            title: "Weekly sync".into(),
            created_at: Utc.with_ymd_and_hms(2026, 12, 14, 8, 55, 0).unwrap(),
            folder_path: None,
            segments: vec![LocalSegment { text: "Hello there.".into(), start: Some(0.0), end: Some(1.2) }],
        }
    }

    fn extras() -> CallExtras {
        CallExtras {
            hq_platform: "GOOGLE_MEET",
            attendees: vec![("anil@acme.com".into(), Some("Anil Kumar".into()))],
            me: (Some("teja@aiwahlabs.com".into()), Some("Teja Matta".into())),
            meeting_type: Some("client".into()),
            lines: Some(vec![
                line("1", "Teja Matta", Some(Side::Me), "Hello there.", 0.0, 1.2),
                line("2", "Anil Kumar", Some(Side::Them), "Hi Teja.", 1.5, 2.5),
                line("3", "Anil Kumar", None, "(noise)", 3.0, 3.5),
            ]),
            language: Some("en".into()),
            engine: Some("cohere".into()),
            calendar_event_id: Some("abc123_20261214T083000Z".into()),
            client_meeting_id: "meeting-1234".into(),
            keys: CallKeys {
                ical_uid: Some("abc123@google.com".into()),
                instance_start: Some("2026-12-14T08:30:00Z".into()),
                conference_code: Some("abc-defg-hij".into()),
                meeting_url: Some("https://meet.google.com/abc-defg-hij".into()),
                organizer_email: Some("x@aiwahlabs.com".into()),
                recording_started_at: Some("2026-12-14T08:31:06.120Z".into()),
                recording_ended_at: Some("2026-12-14T08:54:26.900Z".into()),
            },
            private: false,
            mic_active_pct: Some(0.42),
            sys_active_pct: Some(0.55),
        }
    }

    fn settings() -> HqSettings {
        HqSettings { api_key: Some("k".into()), ..HqSettings::default() }
    }

    fn sent_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, 9, 1, 0).unwrap()
    }

    #[test]
    fn ingest_body_has_the_new_keys() {
        let body = build_ingest_body(&settings(), &meeting(), Some("p1"), None, &extras(), true, sent_at()).unwrap();
        assert_eq!(body["recorder"], serde_json::json!({ "email": "teja@aiwahlabs.com", "name": "Teja Matta" }));
        assert_eq!(
            body["calendar"],
            serde_json::json!({
                "eventId": "abc123_20261214T083000Z",
                "iCalUid": "abc123@google.com",
                "instanceStart": "2026-12-14T08:30:00Z",
                "meetingUrl": "https://meet.google.com/abc-defg-hij",
                "organizerEmail": "x@aiwahlabs.com",
            })
        );
        assert_eq!(body["conference"], serde_json::json!({ "platform": "GOOGLE_MEET", "code": "abc-defg-hij" }));
        assert_eq!(
            body["recording"],
            serde_json::json!({
                "clientMeetingId": "meeting-1234",
                "startedAt": "2026-12-14T08:31:06.120Z",
                "endedAt": "2026-12-14T08:54:26.900Z",
                "clientSentAt": "2026-12-14T09:01:00.000Z",
                "micActivePct": 0.42,
                "sysActivePct": 0.55,
                "private": false,
            })
        );
    }

    #[test]
    fn ingest_body_keeps_the_old_fields() {
        let body = build_ingest_body(&settings(), &meeting(), Some("p1"), None, &extras(), true, sent_at()).unwrap();
        assert_eq!(body["title"], "Weekly sync");
        assert_eq!(body["transcript"], "Teja Matta: Hello there.\nAnil Kumar: Hi Teja. (noise)");
        assert_eq!(body["platform"], "GOOGLE_MEET");
        assert_eq!(body["source"], "aiwah-minutes-desktop");
        assert_eq!(body["transcriptionEngine"], "ON_DEVICE");
        assert_eq!(body["meetingType"], "client");
        assert_eq!(body["calendarEventId"], "abc123_20261214T083000Z");
        assert_eq!(body["meetingUrl"], "https://meet.google.com/abc-defg-hij");
        assert_eq!(body["organizerEmail"], "x@aiwahlabs.com");
        assert_eq!(body["language"], "en");
        assert_eq!(body["projectId"], "p1");
        assert_eq!(body["autoLinked"], true);
        assert_eq!(body["startedAt"], "2026-12-14T08:31:06.120Z");
        assert_eq!(body["endedAt"], "2026-12-14T08:54:26.900Z");
        assert_eq!(body["attendees"][0]["email"], "teja@aiwahlabs.com");
        assert_eq!(body["attendees"][1]["email"], "anil@acme.com");
    }

    #[test]
    fn segments_carry_the_side() {
        let body = build_ingest_body(&settings(), &meeting(), None, None, &extras(), false, sent_at()).unwrap();
        let segs = body["segments"].as_array().unwrap();
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], serde_json::json!({ "text": "Hello there.", "speaker": "Teja Matta", "side": "me", "startMs": 0.0, "endMs": 1200.0 }));
        assert_eq!(segs[1]["side"], "them");
        assert_eq!(segs[1]["startMs"], 1500.0);
        // A line whose side is unknown has no side.
        assert!(segs[2].get("side").is_none());
        assert!(body.get("projectId").is_none() && body.get("autoLinked").is_none());
    }

    #[test]
    fn unlabelled_meeting_sends_no_sides_and_omits_unknown_keys() {
        let mut e = extras();
        e.lines = None;
        e.calendar_event_id = None;
        e.keys = CallKeys::default();
        e.mic_active_pct = None;
        e.sys_active_pct = None;
        e.private = true;
        let body = build_ingest_body(&settings(), &meeting(), None, None, &e, false, sent_at()).unwrap();
        assert_eq!(body["transcript"], "Hello there.");
        assert!(body["segments"][0].get("side").is_none());
        assert!(body.get("calendar").is_none() && body.get("meetingUrl").is_none());
        // No room known: the platform alone.
        assert_eq!(body["conference"], serde_json::json!({ "platform": "GOOGLE_MEET" }));
        // Times fall back to the saved time minus the transcript length.
        assert_eq!(body["recording"]["endedAt"], "2026-12-14T08:55:00.000Z");
        assert_eq!(body["recording"]["startedAt"], "2026-12-14T08:54:58.800Z");
        assert!(body["recording"].get("micActivePct").is_none() && body["recording"].get("sysActivePct").is_none());
        assert_eq!(body["recording"]["private"], true);
    }

    #[test]
    fn recorder_falls_back_to_the_hq_user() {
        let mut e = extras();
        e.me = (None, None);
        let s = HqSettings { user_email: Some("hq@aiwahlabs.com".into()), user_name: Some("HQ User".into()), ..settings() };
        let body = build_ingest_body(&s, &meeting(), None, None, &e, false, sent_at()).unwrap();
        assert_eq!(body["recorder"], serde_json::json!({ "email": "hq@aiwahlabs.com", "name": "HQ User" }));
        let none = build_ingest_body(&settings(), &meeting(), None, None, &e, false, sent_at()).unwrap();
        assert!(none.get("recorder").is_none());
    }

    #[test]
    fn empty_transcript_is_not_sent() {
        let mut m = meeting();
        m.segments.clear();
        let mut e = extras();
        e.lines = None;
        assert!(build_ingest_body(&settings(), &m, None, None, &e, false, sent_at()).is_err());
    }

    #[test]
    fn idempotency_key_format() {
        let body = build_ingest_body(&settings(), &meeting(), None, None, &extras(), false, sent_at()).unwrap();
        let k = idempotency_key("m", &body);
        let hex = k.strip_prefix("minutes-m-").unwrap();
        assert_eq!(hex.len(), 12);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // Sent again later: the same key.
        let later = build_ingest_body(&settings(), &meeting(), None, None, &extras(), false, sent_at() + chrono::Duration::minutes(5)).unwrap();
        assert_eq!(idempotency_key("m", &later), k);
        // New text, or made private: a new key, so HQ sees the change.
        let mut changed = body.clone();
        changed["transcript"] = serde_json::json!("other words");
        assert_ne!(idempotency_key("m", &changed), k);
        let mut e = extras();
        e.private = true;
        let private = build_ingest_body(&settings(), &meeting(), None, None, &e, false, sent_at()).unwrap();
        assert_ne!(idempotency_key("m", &private), k);
    }

    #[test]
    fn upload_query_is_flat() {
        let q: std::collections::HashMap<&str, String> =
            build_upload_query(&settings(), &meeting(), "ml", None, &extras(), false, sent_at()).into_iter().collect();
        assert_eq!(q["recorderEmail"], "teja@aiwahlabs.com");
        assert_eq!(q["recorderName"], "Teja Matta");
        assert_eq!(q["iCalUid"], "abc123@google.com");
        assert_eq!(q["instanceStart"], "2026-12-14T08:30:00Z");
        assert_eq!(q["conferenceCode"], "abc-defg-hij");
        assert_eq!(q["clientMeetingId"], "meeting-1234");
        assert_eq!(q["recordingStartedAt"], "2026-12-14T08:31:06.120Z");
        assert_eq!(q["recordingEndedAt"], "2026-12-14T08:54:26.900Z");
        assert_eq!(q["clientSentAt"], "2026-12-14T09:01:00.000Z");
        assert_eq!(q["micActivePct"], "0.42");
        assert_eq!(q["sysActivePct"], "0.55");
        assert_eq!(q["private"], "false");
        // Existing parameters stay.
        assert_eq!(q["calendarEventId"], "abc123_20261214T083000Z");
        assert_eq!(q["meetingUrl"], "https://meet.google.com/abc-defg-hij");
        assert_eq!(q["organizerEmail"], "x@aiwahlabs.com");
        assert_eq!(q["platform"], "GOOGLE_MEET");
        assert_eq!(q["language"], "ml-IN");
        assert_eq!(q["source"], "aiwah-minutes-desktop");
    }

    #[test]
    fn hq_answer_about_duplicates() {
        let d = dedupe_from(&serde_json::json!({
            "meetingId": "cm1", "status": "TRANSCRIBING", "queued": true,
            "recordingId": "cmr", "matched": true, "matchMethod": "conference",
            "matchScore": 0.97, "recordingsCount": 2, "isPrimary": false
        }));
        assert_eq!(
            d,
            Dedupe { recording_id: Some("cmr".into()), matched: Some(true), recordings_count: Some(2), match_method: Some("conference".into()) }
        );
        // An older server says none of it; a null method is no method.
        assert_eq!(dedupe_from(&serde_json::json!({ "meetingId": "cm1", "status": "TRANSCRIBING" })), Dedupe::default());
        let unmatched = dedupe_from(&serde_json::json!({ "matched": false, "matchMethod": null, "recordingsCount": 1 }));
        assert_eq!((unmatched.matched, unmatched.match_method, unmatched.recordings_count), (Some(false), None, Some(1)));
    }
}
