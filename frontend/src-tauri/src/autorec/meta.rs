//! AIWAH: per-meeting call metadata: which platform the call was on (drives the
//! sidebar folders and the HQ `platform` field), the meeting type (template), and
//! the Google Calendar event it belongs to (title, attendees for lead matching).

use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

use super::calendar::{CalendarEvent, EventAttendee};
use super::platform::CallPlatform;

/// Meeting types ("templates"). Guessed from the title and attendees, editable per meeting.
pub const MEETING_TYPES: &[(&str, &str)] = &[
    ("hiring", "Hiring screen"),
    ("discovery", "Discovery call"),
    ("demo", "Demo"),
    ("client", "Client call"),
    ("internal", "Internal"),
    ("other", "Other"),
];

pub fn is_valid_type(t: &str) -> bool {
    MEETING_TYPES.iter().any(|(k, _)| *k == t)
}

/// What we know about the recording that is running right now.
#[derive(Debug, Clone)]
pub struct RecordingContext {
    pub platform: CallPlatform,
    pub app_name: Option<String>,
    pub app_id: Option<String>,
    /// "manual" | "prompt" | "calendar"
    pub source: &'static str,
    pub event: Option<CalendarEvent>,
    pub title: Option<String>,
    pub started_at: DateTime<Utc>,
    /// AIWAH: the room actually joined: Meet code (lowercase xxx-xxxx-xxx) or Zoom meeting id.
    pub conference_code: Option<String>,
}

impl RecordingContext {
    /// Keep the room up to date. A code read from the call's browser tab is the room really
    /// joined, so it wins over the calendar event's; the event's code only fills a gap.
    pub fn apply_conference(&mut self, tab_code: Option<String>) {
        match tab_code {
            Some(code) => self.conference_code = Some(code),
            None if self.conference_code.is_none() => {
                self.conference_code = self.event.as_ref().and_then(|e| e.conference_code.clone());
            }
            None => {}
        }
    }
}

/// AIWAH: exact start and stop of the last recording (laptop clock). The start is stamped when
/// capture really begins and the stop when it is asked to end, not when the meeting is saved.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecordingSpan {
    pub started: Option<DateTime<Utc>>,
    pub ended: Option<DateTime<Utc>>,
}

static SPAN: Mutex<RecordingSpan> = Mutex::new(RecordingSpan { started: None, ended: None });

pub fn mark_started() {
    let now = Utc::now();
    if let Ok(mut s) = SPAN.lock() {
        *s = RecordingSpan { started: Some(now), ended: None };
    }
    update_current(|c| c.started_at = now);
}

pub fn mark_stopped() {
    if let Ok(mut s) = SPAN.lock() {
        s.ended = Some(Utc::now());
    }
}

/// Hand over the span of the recording that just ended.
pub fn take_span() -> RecordingSpan {
    SPAN.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default()
}

fn ms(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Whole seconds, like Google writes event times.
fn secs(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

static CURRENT: Mutex<Option<RecordingContext>> = Mutex::new(None);

pub fn set_current(ctx: RecordingContext) {
    if let Ok(mut g) = CURRENT.lock() {
        *g = Some(ctx);
    }
}

pub fn current() -> Option<RecordingContext> {
    CURRENT.lock().ok().and_then(|g| g.clone())
}

pub fn update_current(f: impl FnOnce(&mut RecordingContext)) {
    if let Ok(mut g) = CURRENT.lock() {
        if let Some(ctx) = g.as_mut() {
            f(ctx);
        }
    }
}

fn take_current() -> Option<RecordingContext> {
    CURRENT.lock().ok().and_then(|mut g| g.take())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingMeta {
    pub meeting_id: String,
    pub platform: String,
    pub meeting_type: String,
    pub source: String,
    pub app_name: Option<String>,
    pub calendar_event_id: Option<String>,
    pub attendees: Vec<EventAttendee>,
}

type MetaRow = (String, String, String, String, Option<String>, Option<String>, Option<String>);

fn from_row(r: MetaRow) -> MeetingMeta {
    MeetingMeta {
        meeting_id: r.0,
        platform: r.1,
        meeting_type: r.2,
        source: r.3,
        app_name: r.4,
        calendar_event_id: r.5,
        attendees: r.6.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
    }
}

const SELECT: &str =
    "SELECT meeting_id, platform, meeting_type, source, app_name, calendar_event_id, attendees_json FROM aiwah_meeting_meta";

pub async fn get_meta(pool: &SqlitePool, meeting_id: &str) -> Option<MeetingMeta> {
    let row: Option<MetaRow> = sqlx::query_as(&format!("{} WHERE meeting_id = ?", SELECT))
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    row.map(from_row)
}

pub async fn list_meta(pool: &SqlitePool) -> Result<Vec<MeetingMeta>, String> {
    let rows: Vec<MetaRow> = sqlx::query_as(SELECT)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("Failed to read meeting folders: {}", e))?;
    Ok(rows.into_iter().map(from_row).collect())
}

pub async fn update_meta(
    pool: &SqlitePool,
    meeting_id: &str,
    platform: Option<String>,
    meeting_type: Option<String>,
) -> Result<(), String> {
    if let Some(t) = meeting_type.as_deref() {
        if !is_valid_type(t) {
            return Err(format!("Unknown meeting type: {}", t));
        }
    }
    let platform = platform.map(|p| CallPlatform::from_str(&p).as_str().to_string());
    ensure_row(pool, meeting_id).await?;
    sqlx::query(
        "UPDATE aiwah_meeting_meta SET platform = COALESCE(?, platform), meeting_type = COALESCE(?, meeting_type)
         WHERE meeting_id = ?",
    )
    .bind(platform)
    .bind(meeting_type)
    .bind(meeting_id)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Remove folder/sync rows whose meeting was deleted (no foreign keys on our tables).
pub async fn cleanup_orphans(pool: &SqlitePool) {
    for sql in [
        "DELETE FROM aiwah_meeting_meta WHERE meeting_id NOT IN (SELECT id FROM meetings)",
        "DELETE FROM hq_meeting_sync WHERE meeting_id NOT IN (SELECT id FROM meetings)",
        "DELETE FROM aiwah_transcript_speaker WHERE meeting_id NOT IN (SELECT id FROM meetings)",
        "DELETE FROM aiwah_meeting_language WHERE meeting_id NOT IN (SELECT id FROM meetings)",
    ] {
        match sqlx::query(sql).execute(pool).await {
            Ok(r) if r.rows_affected() > 0 => log::info!("Removed {} leftover rows of deleted meetings", r.rows_affected()),
            Ok(_) => {}
            Err(e) => log::warn!("Cleanup of deleted meetings' rows failed: {}", e),
        }
    }
}

fn domain(email: &str) -> Option<String> {
    email.rsplit_once('@').map(|(_, d)| d.trim().to_lowercase())
}

/// Template guess from the title and who was invited.
pub fn guess_type(title: &str, attendees: &[EventAttendee], self_email: Option<&str>) -> &'static str {
    let t = title.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["interview", "introductory conversation", "screening", "candidate", "hiring", "intern "]) {
        return "hiring";
    }
    if has(&["discovery", "requirement", "scoping"]) {
        return "discovery";
    }
    if has(&["demo", "walkthrough", "walk-through", "presentation"]) {
        return "demo";
    }
    let own = self_email.and_then(domain);
    let others: Vec<&EventAttendee> = attendees.iter().filter(|a| !a.is_self).collect();
    if let Some(own) = own {
        let generic = ["gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "yahoo.com", "icloud.com"];
        let is_internal = |a: &&EventAttendee| domain(&a.email).map(|d| d == own && !generic.contains(&d.as_str())).unwrap_or(false);
        if !others.is_empty() && others.iter().all(is_internal) {
            return "internal";
        }
        if others.iter().any(|a| !is_internal(a)) {
            return "client";
        }
    }
    if has(&["standup", "stand-up", "sync", "all hands", "all-hands", "1:1", "retro", "planning"]) {
        return "internal";
    }
    "other"
}

/// Called when a meeting is saved: store what we knew about the call. Keeps an
/// existing row (e.g. the user already moved it to another folder).
pub async fn persist_for_meeting(pool: &SqlitePool, meeting_id: &str, self_email: Option<&str>, span: RecordingSpan) {
    let ctx = take_current().filter(|c| Utc::now().signed_duration_since(c.started_at).num_hours() < 12);
    persist_call(pool, meeting_id, self_email, ctx, span).await;
}

/// The same for a call whose context the caller holds (a recovered recording), leaving the
/// running recording's context alone.
pub async fn persist_call(
    pool: &SqlitePool,
    meeting_id: &str,
    self_email: Option<&str>,
    ctx: Option<RecordingContext>,
    span: RecordingSpan,
) {
    let title: String = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|(t,)| t)
        .unwrap_or_default();

    let (platform, source, app_name, event) = match &ctx {
        Some(c) => (c.platform, c.source, c.app_name.clone(), c.event.clone()),
        None => (CallPlatform::Other, "manual", None, None),
    };
    let attendees: Vec<EventAttendee> = event.as_ref().map(|e| e.attendees.clone()).unwrap_or_default();
    let meeting_type = guess_type(&title, &attendees, self_email);
    let result = sqlx::query(
        "INSERT OR IGNORE INTO aiwah_meeting_meta
           (meeting_id, platform, meeting_type, source, app_name, calendar_event_id, attendees_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(meeting_id)
    .bind(platform.as_str())
    .bind(meeting_type)
    .bind(source)
    .bind(app_name)
    .bind(event.as_ref().map(|e| e.id.clone()))
    .bind(serde_json::to_string(&attendees).ok())
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await;
    if let Err(e) = result {
        log::warn!("Could not save meeting call metadata: {}", e);
    }

    // AIWAH: keys HQ uses to recognise the same call recorded by teammates.
    let keys = call_keys_for(ctx.as_ref(), span);
    let result = sqlx::query(
        "UPDATE aiwah_meeting_meta SET ical_uid = ?, instance_start = ?, conference_code = ?, meeting_url = ?,
           organizer_email = ?, recording_started_at = ?, recording_ended_at = ? WHERE meeting_id = ?",
    )
    .bind(keys.ical_uid)
    .bind(keys.instance_start)
    .bind(keys.conference_code)
    .bind(keys.meeting_url)
    .bind(keys.organizer_email)
    .bind(keys.recording_started_at)
    .bind(keys.recording_ended_at)
    .bind(meeting_id)
    .execute(pool)
    .await;
    if let Err(e) = result {
        log::warn!("Could not save meeting call keys: {}", e);
    }
}

/// What is stored per recording for HQ (the call keys).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallKeys {
    pub ical_uid: Option<String>,
    /// The event's `original_start`, else its start (RFC 3339 UTC).
    pub instance_start: Option<String>,
    pub conference_code: Option<String>,
    pub meeting_url: Option<String>,
    pub organizer_email: Option<String>,
    pub recording_started_at: Option<String>,
    pub recording_ended_at: Option<String>,
}

fn call_keys_for(ctx: Option<&RecordingContext>, span: RecordingSpan) -> CallKeys {
    let event = ctx.and_then(|c| c.event.as_ref());
    CallKeys {
        ical_uid: event.and_then(|e| e.ical_uid.clone()),
        instance_start: event.map(|e| secs(e.original_start.unwrap_or(e.start))),
        conference_code: ctx.and_then(|c| c.conference_code.clone()),
        meeting_url: event.and_then(|e| e.meeting_url.clone()),
        organizer_email: event.and_then(|e| e.organizer_email.clone()),
        recording_started_at: span.started.or(ctx.map(|c| c.started_at)).map(ms),
        recording_ended_at: span.ended.map(ms),
    }
}

type KeysRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

pub async fn get_call_keys(pool: &SqlitePool, meeting_id: &str) -> CallKeys {
    let row: Option<KeysRow> = sqlx::query_as(
        "SELECT ical_uid, instance_start, conference_code, meeting_url, organizer_email, recording_started_at,
                recording_ended_at FROM aiwah_meeting_meta WHERE meeting_id = ?",
    )
    .bind(meeting_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match row {
        Some(r) => CallKeys {
            ical_uid: r.0,
            instance_start: r.1,
            conference_code: r.2,
            meeting_url: r.3,
            organizer_email: r.4,
            recording_started_at: r.5,
            recording_ended_at: r.6,
        },
        None => CallKeys::default(),
    }
}

/// Create the row for meetings recorded before this feature existed.
async fn ensure_row(pool: &SqlitePool, meeting_id: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT OR IGNORE INTO aiwah_meeting_meta (meeting_id, platform, meeting_type, source, created_at)
         VALUES (?, 'other', 'other', 'manual', ?)",
    )
    .bind(meeting_id)
    .bind(Utc::now().to_rfc3339())
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// What HQ did with this meeting's recording, for the meeting page.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HqCallState {
    /// "Keep separate from teammates' recordings" is on for this meeting.
    pub private: bool,
    /// HQ joined this recording to a teammate's meeting. `None`: not sent yet or HQ did not say.
    pub matched: Option<bool>,
    pub recordings_count: Option<i64>,
    /// conference | calendar | fuzzy
    pub match_method: Option<String>,
    pub hq_recording_id: Option<String>,
}

pub async fn get_hq_call_state(pool: &SqlitePool, meeting_id: &str) -> HqCallState {
    let row: Option<(i64, Option<i64>, Option<i64>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT private, hq_matched, hq_recordings_count, hq_match_method, hq_recording_id
         FROM aiwah_meeting_meta WHERE meeting_id = ?",
    )
    .bind(meeting_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match row {
        Some((private, matched, count, method, recording_id)) => HqCallState {
            private: private != 0,
            matched: matched.map(|m| m != 0),
            recordings_count: count,
            match_method: method,
            hq_recording_id: recording_id,
        },
        None => HqCallState::default(),
    }
}

pub async fn set_private(pool: &SqlitePool, meeting_id: &str, private: bool) -> Result<(), String> {
    ensure_row(pool, meeting_id).await?;
    sqlx::query("UPDATE aiwah_meeting_meta SET private = ? WHERE meeting_id = ?")
        .bind(if private { 1i64 } else { 0 })
        .bind(meeting_id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Remember HQ's answer to the last send.
pub async fn save_hq_result(
    pool: &SqlitePool,
    meeting_id: &str,
    recording_id: Option<&str>,
    matched: Option<bool>,
    recordings_count: Option<i64>,
    match_method: Option<&str>,
) -> Result<(), String> {
    ensure_row(pool, meeting_id).await?;
    sqlx::query(
        "UPDATE aiwah_meeting_meta SET hq_recording_id = ?, hq_matched = ?, hq_recordings_count = ?, hq_match_method = ?
         WHERE meeting_id = ?",
    )
    .bind(recording_id)
    .bind(matched.map(|m| if m { 1i64 } else { 0 }))
    .bind(recordings_count)
    .bind(match_method)
    .bind(meeting_id)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn a(email: &str, is_self: bool) -> EventAttendee {
        EventAttendee { email: email.to_string(), name: None, is_self, response: None, is_organizer: false, optional: false }
    }

    #[test]
    fn type_guess() {
        let me = Some("me@aiwahlabs.com");
        assert_eq!(guess_type("Introductory Conversation - Asha", &[], me), "hiring");
        assert_eq!(guess_type("Discovery call: Acme", &[], me), "discovery");
        assert_eq!(guess_type("CRM demo", &[], me), "demo");
        assert_eq!(guess_type("Weekly", &[a("me@aiwahlabs.com", true), a("x@aiwahlabs.com", false)], me), "internal");
        assert_eq!(guess_type("Weekly", &[a("me@aiwahlabs.com", true), a("ceo@acme.com", false)], me), "client");
        assert_eq!(guess_type("Daily standup", &[], me), "internal");
        assert_eq!(guess_type("Chat", &[], None), "other");
    }

    fn event(code: Option<&str>) -> CalendarEvent {
        let start = Utc.with_ymd_and_hms(2026, 12, 14, 8, 30, 0).unwrap();
        CalendarEvent {
            id: "abc123_20261214T083000Z".into(),
            title: "Sync".into(),
            start,
            end: start + chrono::Duration::minutes(30),
            meeting_url: Some("https://meet.google.com/abc-defg-hij".into()),
            attendees: Vec::new(),
            organizer_email: Some("x@aiwahlabs.com".into()),
            self_response: None,
            description: None,
            all_day: false,
            html_link: None,
            ical_uid: Some("abc123@google.com".into()),
            recurring_event_id: Some("abc123".into()),
            original_start: None,
            conference_code: code.map(str::to_string),
        }
    }

    fn ctx(event: Option<CalendarEvent>) -> RecordingContext {
        RecordingContext {
            platform: CallPlatform::GoogleMeet,
            app_name: None,
            app_id: None,
            source: "calendar",
            event,
            title: None,
            started_at: Utc.with_ymd_and_hms(2026, 12, 14, 8, 31, 6).unwrap(),
            conference_code: None,
        }
    }

    #[test]
    fn call_keys_use_the_event_and_the_exact_span() {
        let span = RecordingSpan {
            started: Some(Utc.with_ymd_and_hms(2026, 12, 14, 8, 31, 7).unwrap()),
            ended: Some(Utc.with_ymd_and_hms(2026, 12, 14, 8, 54, 26).unwrap()),
        };
        let mut c = ctx(Some(event(Some("abc-defg-hij"))));
        c.conference_code = Some("abc-defg-hij".into());
        let k = call_keys_for(Some(&c), span);
        assert_eq!(k.ical_uid.as_deref(), Some("abc123@google.com"));
        // No original start: the event's own start is the instance start.
        assert_eq!(k.instance_start.as_deref(), Some("2026-12-14T08:30:00Z"));
        assert_eq!(k.conference_code.as_deref(), Some("abc-defg-hij"));
        assert_eq!(k.meeting_url.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert_eq!(k.organizer_email.as_deref(), Some("x@aiwahlabs.com"));
        assert_eq!(k.recording_started_at.as_deref(), Some("2026-12-14T08:31:07.000Z"));
        assert_eq!(k.recording_ended_at.as_deref(), Some("2026-12-14T08:54:26.000Z"));

        // A recurring occurrence uses originalStartTime.
        let mut e = event(None);
        e.original_start = Some(Utc.with_ymd_and_hms(2026, 12, 7, 8, 30, 0).unwrap());
        let k = call_keys_for(Some(&ctx(Some(e))), RecordingSpan::default());
        assert_eq!(k.instance_start.as_deref(), Some("2026-12-07T08:30:00Z"));
        // Without a stamped span the context's start is used, and there is no end.
        assert_eq!(k.recording_started_at.as_deref(), Some("2026-12-14T08:31:06.000Z"));
        assert!(k.recording_ended_at.is_none());

        // A call with no calendar event keeps only what the recording itself knows.
        let mut c = ctx(None);
        c.conference_code = Some("qqq-qqqq-qqq".into());
        let k = call_keys_for(Some(&c), RecordingSpan::default());
        assert!(k.ical_uid.is_none() && k.instance_start.is_none() && k.meeting_url.is_none());
        assert_eq!(k.conference_code.as_deref(), Some("qqq-qqqq-qqq"));
    }

    #[test]
    fn the_tab_code_wins_over_the_calendar_code() {
        let mut c = ctx(Some(event(Some("abc-defg-hij"))));
        c.apply_conference(None);
        assert_eq!(c.conference_code.as_deref(), Some("abc-defg-hij"));
        // The tab shows another room: that is the one joined.
        c.apply_conference(Some("xyz-wxyz-xyz".into()));
        assert_eq!(c.conference_code.as_deref(), Some("xyz-wxyz-xyz"));
        // The tab is out of view later: keep what was seen.
        c.apply_conference(None);
        assert_eq!(c.conference_code.as_deref(), Some("xyz-wxyz-xyz"));
        // No event, no tab: nothing to say.
        let mut none = ctx(None);
        none.apply_conference(None);
        assert!(none.conference_code.is_none());
        // Found later in the call.
        none.apply_conference(Some("qqq-qqqq-qqq".into()));
        assert_eq!(none.conference_code.as_deref(), Some("qqq-qqqq-qqq"));
    }
}
