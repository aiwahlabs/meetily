//! AIWAH: what the Meetings list shows next to each title: how long the call was
//! recorded for, and which project or lead it sits under in HQ.

use super::{client, get_json, get_sync_records, list_targets, load_settings, HqSettings};
use crate::state::AppState;
use chrono::DateTime;
use futures_util::future::join_all;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// Meetings asked for at the same time when HQ's recent list does not have them.
const LOOKUPS: usize = 6;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingTiming {
    pub meeting_id: String,
    pub duration_seconds: Option<f64>,
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HqLink {
    pub meeting_id: String,
    pub project: Option<String>,
    pub lead: Option<String>,
}

/// The time between starting and stopping the recording. Meetings saved before those
/// were kept fall back to the end of the last thing said.
fn recorded_seconds(started: Option<&str>, ended: Option<&str>, last_word: Option<f64>) -> Option<f64> {
    let span = started.zip(ended).and_then(|(s, e)| {
        let s = DateTime::parse_from_rfc3339(s).ok()?;
        let e = DateTime::parse_from_rfc3339(e).ok()?;
        Some((e - s).num_milliseconds() as f64 / 1000.0)
    });
    span.filter(|v| *v > 0.0).or(last_word.filter(|v| *v > 0.0))
}

/// From a row of HQ's meeting list, which carries ids only. `None` when an id has no
/// name in `names`, so the meeting has to be looked up on its own.
fn link_from_summary(meeting_id: &str, summary: &Value, names: &HashMap<String, String>) -> Option<HqLink> {
    let name = |key: &str| match summary.get(key).and_then(Value::as_str) {
        None => Some(None),
        Some(id) => names.get(id).cloned().map(Some),
    };
    Some(HqLink { meeting_id: meeting_id.to_string(), project: name("projectId")?, lead: name("leadId")? })
}

/// From one HQ meeting, which carries the project and lead with their names.
fn link_from_detail(meeting_id: &str, meeting: &Value, names: &HashMap<String, String>) -> HqLink {
    let name = |key: &str| {
        let item = meeting.get(key)?;
        let listed = item.get("id").and_then(Value::as_str).and_then(|id| names.get(id).cloned());
        listed.or_else(|| item.get("name").and_then(Value::as_str).map(str::to_string))
    };
    HqLink { meeting_id: meeting_id.to_string(), project: name("project"), lead: name("lead") }
}

/// HQ merges recordings of one call, and says where a meeting went.
fn merged_into(error: &Value) -> Option<String> {
    error.pointer("/error/details/mergedInto").and_then(Value::as_str).map(str::to_string)
}

async fn fetch_meeting(settings: &HqSettings, hq_meeting_id: &str) -> Option<Value> {
    let key = settings.api_key.as_deref()?.trim().to_string();
    let http = client(Duration::from_secs(20)).ok()?;
    let mut id = hq_meeting_id.to_string();
    for _ in 0..2 {
        let resp = http.get(settings.url(&format!("/v1/meetings/{}", id))).bearer_auth(&key).send().await.ok()?;
        let found = resp.status().is_success();
        let body: Value = resp.json().await.ok()?;
        if found {
            return Some(body);
        }
        id = merged_into(&body)?;
    }
    None
}

async fn look_up(settings: &HqSettings, meeting_id: &str, hq_meeting_id: &str, names: &HashMap<String, String>) -> Option<HqLink> {
    let meeting = fetch_meeting(settings, hq_meeting_id).await?;
    Some(link_from_detail(meeting_id, &meeting, names))
}

#[tauri::command]
pub async fn aiwah_meeting_timings(state: tauri::State<'_, AppState>) -> Result<Vec<MeetingTiming>, String> {
    let rows: Vec<(String, Option<String>, Option<String>, Option<f64>)> = sqlx::query_as(
        "SELECT m.id, x.recording_started_at, x.recording_ended_at, t.seconds
         FROM meetings m
         LEFT JOIN aiwah_meeting_meta x ON x.meeting_id = m.id
         LEFT JOIN (SELECT meeting_id, MAX(audio_end_time) AS seconds FROM transcripts GROUP BY meeting_id) t
           ON t.meeting_id = m.id",
    )
    .fetch_all(state.db_manager.pool())
    .await
    .map_err(|e| format!("Failed to read recording lengths: {}", e))?;

    Ok(rows
        .into_iter()
        .map(|(meeting_id, started, ended, last_word)| MeetingTiming {
            meeting_id,
            duration_seconds: recorded_seconds(started.as_deref(), ended.as_deref(), last_word),
            started_at: started,
        })
        .collect())
}

/// Where each uploaded meeting sits in HQ. A meeting HQ could not be asked about is left
/// out, so the list never says "no project" for one it does not know.
#[tauri::command]
pub async fn hq_meeting_links(state: tauri::State<'_, AppState>) -> Result<Vec<HqLink>, String> {
    let pool = state.db_manager.pool();
    let settings = load_settings(pool).await?;
    if !settings.is_configured() {
        return Ok(Vec::new());
    }
    let uploaded: Vec<(String, String)> = get_sync_records(pool, &[])
        .await?
        .into_iter()
        .filter(|r| r.status == "synced")
        .filter_map(|r| Some((r.meeting_id, r.hq_meeting_id?)))
        .collect();
    if uploaded.is_empty() {
        return Ok(Vec::new());
    }

    let names: HashMap<String, String> =
        list_targets(&settings).await.unwrap_or_default().into_iter().map(|t| (t.id, t.label)).collect();
    let body = get_json(&settings, "/v1/meetings?limit=200").await?;
    let recent: HashMap<&str, &Value> = body
        .get("meetings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.get("id")?.as_str()?, m)))
        .collect();

    let mut links = Vec::new();
    let mut missing = Vec::new();
    for (meeting_id, hq_id) in uploaded {
        match recent.get(hq_id.as_str()).and_then(|m| link_from_summary(&meeting_id, m, &names)) {
            Some(link) => links.push(link),
            None => missing.push((meeting_id, hq_id)),
        }
    }
    for batch in missing.chunks(LOOKUPS) {
        let found = join_all(batch.iter().map(|(meeting_id, hq_id)| look_up(&settings, meeting_id, hq_id, &names))).await;
        links.extend(found.into_iter().flatten());
    }
    Ok(links)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names() -> HashMap<String, String> {
        HashMap::from([("p1".to_string(), "Website".to_string()), ("l1".to_string(), "AL7 — Acme".to_string())])
    }

    #[test]
    fn length_is_the_recording_span_then_the_last_word() {
        let span = recorded_seconds(Some("2026-01-01T10:00:00.000Z"), Some("2026-01-01T10:30:00.000Z"), Some(60.0));
        assert_eq!(span, Some(1800.0));
        assert_eq!(recorded_seconds(Some("2026-01-01T10:00:00.000Z"), None, Some(60.0)), Some(60.0));
        assert_eq!(recorded_seconds(None, None, None), None);
    }

    #[test]
    fn a_list_row_is_only_trusted_when_every_id_has_a_name() {
        let link = link_from_summary("m", &json!({ "projectId": "p1", "leadId": null }), &names()).unwrap();
        assert_eq!(link.project.as_deref(), Some("Website"));
        assert_eq!(link.lead, None);
        assert_eq!(link_from_summary("m", &json!({ "leadId": "unknown" }), &names()), None);
    }

    #[test]
    fn one_meeting_names_its_project_and_lead() {
        let meeting = json!({ "project": { "id": "p9", "name": "Internal" }, "lead": { "id": "l1", "name": "Acme" } });
        let link = link_from_detail("m", &meeting, &names());
        assert_eq!(link.project.as_deref(), Some("Internal"));
        assert_eq!(link.lead.as_deref(), Some("AL7 — Acme"));
    }

    #[test]
    fn a_merged_meeting_says_where_it_went() {
        let error = json!({ "error": { "details": { "mergedInto": "abc" } } });
        assert_eq!(merged_into(&error).as_deref(), Some("abc"));
        assert_eq!(merged_into(&json!({ "error": {} })), None);
    }
}
