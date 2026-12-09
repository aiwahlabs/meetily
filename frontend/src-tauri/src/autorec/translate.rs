//! AIWAH: English transcripts for Indian-language meetings.
//!
//! IndicConformer writes the transcript in the spoken language's script (Malayalam, Tamil, …).
//! When "Transcribe into English" is on, the language router then translates every line into
//! English with the summary model the user picked (on-device or cloud), keeping each line's
//! timing and speaker. The original lines are kept next to the recording
//! (`transcript-original-<code>.json`). On any problem the original transcript stays.

use std::collections::HashMap;
use std::path::Path;

use sqlx::SqlitePool;
use tauri::{AppHandle, Manager, Runtime};

use crate::database::repositories::setting::SettingsRepository;
use crate::summary::llm_client::{generate_summary, LLMProvider};

/// Lines and characters sent to the model at once (Indian scripts take many tokens each).
const BATCH_LINES: usize = 20;
const BATCH_CHARS: usize = 1500;
/// Below this share of translated lines the result is not used.
const MIN_TRANSLATED: f64 = 0.8;

struct Model {
    provider: LLMProvider,
    name: String,
    api_key: String,
    ollama_endpoint: Option<String>,
    custom_endpoint: Option<String>,
    max_tokens: Option<u32>,
    temperature: Option<f32>,
    top_p: Option<f32>,
}

async fn load_model(pool: &SqlitePool) -> Result<Model, String> {
    let setting = SettingsRepository::get_model_config(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("No summary model is set up")?;
    let provider = LLMProvider::from_str(&setting.provider)?;
    let mut model = Model {
        provider: provider.clone(),
        name: setting.model.clone(),
        api_key: String::new(),
        ollama_endpoint: setting.ollama_endpoint.clone(),
        custom_endpoint: None,
        max_tokens: None,
        temperature: None,
        top_p: None,
    };
    match provider {
        LLMProvider::BuiltInAI | LLMProvider::Ollama => {}
        LLMProvider::CustomOpenAI => {
            let c = SettingsRepository::get_custom_openai_config(pool)
                .await
                .map_err(|e| e.to_string())?
                .ok_or("The custom AI endpoint is not set up")?;
            model.name = c.model;
            model.api_key = c.api_key.unwrap_or_default();
            model.custom_endpoint = Some(c.endpoint);
            model.max_tokens = c.max_tokens.map(|t| t as u32);
            model.temperature = c.temperature;
            model.top_p = c.top_p;
        }
        _ => {
            model.api_key = SettingsRepository::get_api_key(pool, &setting.provider)
                .await
                .map_err(|e| e.to_string())?
                .filter(|k| !k.trim().is_empty())
                .ok_or_else(|| format!("No API key for {}", setting.provider))?;
        }
    }
    Ok(model)
}

fn system_prompt(language: &str) -> String {
    format!(
        "You translate meeting transcripts from {language} into English. The text came from speech \
         recognition, so it may have small errors; translate the meaning naturally. Keep names, \
         numbers and any English words as they are. Translate every line, even short ones. \
         Reply with the same numbered lines in English only, one per line, as `<number>: <English>`, \
         and nothing else."
    )
}

fn user_prompt(lines: &[(usize, &str)]) -> String {
    let mut s = String::from("Translate these lines into English:\n\n");
    for (n, text) in lines {
        s.push_str(&format!("{}: {}\n", n, text.replace('\n', " ")));
    }
    s
}

/// `<number>: <text>` lines from a model reply (also accepts `1.` and `1)`).
fn parse_reply(reply: &str) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    for line in reply.lines() {
        let line = line.trim().trim_start_matches(['-', '*']).trim();
        let digits: String = line.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        let rest = line[digits.len()..].trim_start();
        let Some(rest) = rest.strip_prefix([':', '.', ')']) else { continue };
        let text = rest.trim();
        if let (Ok(n), false) = (digits.parse::<usize>(), text.is_empty()) {
            out.insert(n, text.to_string());
        }
    }
    out
}

/// Group lines into batches of at most `BATCH_LINES` lines and about `BATCH_CHARS` characters.
fn batches(texts: &[String]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = 0;
    for (i, t) in texts.iter().enumerate() {
        let len = t.chars().count();
        if i > start && (i - start >= BATCH_LINES || chars + len > BATCH_CHARS) {
            out.push(start..i);
            start = i;
            chars = 0;
        }
        chars += len;
    }
    if start < texts.len() {
        out.push(start..texts.len());
    }
    out
}

/// Translate a meeting's transcript into English in place. Returns the number of lines changed.
pub async fn translate_meeting<R: Runtime>(
    app: &AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    code: &str,
    language: &str,
    folder: Option<&str>,
) -> Result<usize, String> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, transcript FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time, timestamp",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Could not read the transcript: {}", e))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let model = load_model(pool).await?;
    let app_data_dir = app.path().app_data_dir().ok();
    let client = reqwest::Client::new();
    let system = system_prompt(language);
    let texts: Vec<String> = rows.iter().map(|(_, t)| t.trim().to_string()).collect();
    let mut english: Vec<Option<String>> = vec![None; texts.len()];

    for range in batches(&texts) {
        let lines: Vec<(usize, &str)> = range.clone().map(|i| (i - range.start + 1, texts[i].as_str())).collect();
        // Translation wants deterministic output, not the summary preset's sampling.
        let content = if model.provider == LLMProvider::BuiltInAI {
            let dir = app_data_dir.as_ref().ok_or("App data folder is not available")?;
            crate::summary::summary_engine::generate_with_builtin_opts(
                dir,
                &model.name,
                &system,
                &user_prompt(&lines),
                None,
                true,
            )
            .await
            .map_err(|e| e.to_string())?
        } else {
            generate_summary(
                &client,
                &model.provider,
                &model.name,
                &model.api_key,
                &system,
                &user_prompt(&lines),
                model.ollama_endpoint.as_deref(),
                model.custom_endpoint.as_deref(),
                model.max_tokens,
                model.temperature,
                model.top_p,
                app_data_dir.as_ref(),
                None,
            )
            .await?
            .content
        };
        let reply = crate::summary::processor::clean_llm_markdown_detailed(&content).markdown;
        let parsed = parse_reply(&reply);
        for i in range.clone() {
            english[i] = parsed.get(&(i - range.start + 1)).cloned();
        }
    }

    let done = english.iter().filter(|e| e.is_some()).count();
    let share = done as f64 / texts.len() as f64;
    if share < MIN_TRANSLATED {
        return Err(format!("only {} of {} lines came back translated", done, texts.len()));
    }

    // Keep the original lines next to the recording before replacing them.
    if let Some(folder) = folder {
        let original: Vec<serde_json::Value> = rows
            .iter()
            .map(|(id, text)| serde_json::json!({ "id": id, "text": text }))
            .collect();
        let path = Path::new(folder).join(format!("transcript-original-{}.json", code));
        if let Err(e) = std::fs::write(&path, serde_json::to_vec_pretty(&original).unwrap_or_default()) {
            log::warn!("Could not keep the original transcript: {}", e);
        }
    }

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    for ((id, _), text) in rows.iter().zip(&english) {
        if let Some(text) = text {
            sqlx::query("UPDATE transcripts SET transcript = ? WHERE id = ?")
                .bind(text)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Could not save the English transcript: {}", e))?;
        }
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    log::info!("Translated {} of {} transcript lines from {} into English", done, texts.len(), language);
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numbered_lines() {
        let r = parse_reply("1: Hello there\n2. How are you?\n\n- 3) Fine\nNote: ignore\n4:   ");
        assert_eq!(r.get(&1).map(String::as_str), Some("Hello there"));
        assert_eq!(r.get(&2).map(String::as_str), Some("How are you?"));
        assert_eq!(r.get(&3).map(String::as_str), Some("Fine"));
        assert!(!r.contains_key(&4));
        assert_eq!(r.len(), 3);
    }

    #[test]
    fn batches_by_lines_and_chars() {
        let texts: Vec<String> = (0..45).map(|_| "a".repeat(10)).collect();
        let b = batches(&texts);
        assert_eq!(b, vec![0..20, 20..40, 40..45]);
        let long: Vec<String> = vec!["x".repeat(1000), "y".repeat(1000), "z".repeat(10)];
        assert_eq!(batches(&long), vec![0..1, 1..3]);
        assert!(batches(&[]).is_empty());
    }
}
