//! AIWAH: transcribe a saved recording. The one path used after every call, by re-transcribe
//! and by audio import. It decodes the audio, finds speech with VAD, picks the engine, and
//! returns timed lines; saving them is up to the caller.
//!
//! - English and other non-Indian languages: Cohere Transcribe 2.0 nano, on this device.
//! - Indian languages: Sarvam Saaras, online, written in English.
//! - Whisper / Parakeet only when the caller names them (re-transcribe dialog).
//!
//! The language comes from the caller (meeting language picker) or, for "auto", from Whisper
//! language identification over several windows of speech across the whole recording.

use crate::audio::common::split_segment_at_silence;
use crate::audio::decoder::decode_audio_file;
use crate::audio::vad::{get_speech_chunks_with_progress, SpeechSegment};
use crate::autorec::router::{is_indic, picker_language};
use crate::autorec::speakers::Window;
use crate::indic_engine::lid;
use crate::speech_models::{cohere, sarvam};
use crate::state::AppState;
use anyhow::{anyhow, Result};
use log::{debug, info, warn};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime};

/// Error text when VAD finds no speech (the router treats it as "nothing to transcribe").
pub const NO_SPEECH: &str = "No speech detected in audio file";

/// Batch VAD bridges pauses up to this long; the live pipeline's 500 ms would fragment speech.
pub(crate) const VAD_REDEMPTION_TIME_MS: u32 = 2000;
const MAX_SEGMENT_SAMPLES: usize = 25 * 16_000;

/// `(stage, percent 0..=100, message)`
pub type Progress = Arc<dyn Fn(&str, u32, &str) + Send + Sync>;

pub struct Params {
    pub audio_path: PathBuf,
    /// None / "auto" / "cohere": route by language. "localWhisper" / "parakeet": that engine.
    pub provider: Option<String>,
    /// Meeting language picker ("ml", "ml-IN", "auto") or an explicit choice.
    pub language: Option<String>,
    pub model: Option<String>,
    /// me/them loudness of the recording (empty for imports); keeps Sarvam chunks one-sided.
    pub timeline: Vec<Window>,
    /// Indian languages detection may choose from.
    pub allowed_indic: Vec<String>,
    /// Identify the language when the picker does not name one.
    pub detect: bool,
}

#[derive(Debug)]
pub struct Outcome {
    /// (text, start_ms, end_ms) on the recording timeline.
    pub lines: Vec<(String, f64, f64)>,
    pub duration_seconds: f64,
    /// Language spoken: "en" or an Indian-language code.
    pub language: String,
    /// cohere | sarvam | whisper | parakeet
    pub engine: &'static str,
    pub detected: bool,
    /// Something worth telling the user, e.g. parts that could not be transcribed.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Cohere { detected: bool },
    Sarvam { code: String, detected: bool },
    Whisper,
    Parakeet,
}

/// Engine named by the caller, if any.
pub fn explicit_plan(provider: Option<&str>) -> Option<Plan> {
    match provider {
        Some("parakeet") => Some(Plan::Parakeet),
        Some("localWhisper") | Some("whisper") => Some(Plan::Whisper),
        _ => None,
    }
}

/// Plan from the meeting language picker alone; `None` means "detect".
pub fn picker_plan(language: Option<&str>) -> Option<Plan> {
    let code = picker_language(language)?;
    Some(if is_indic(&code) { Plan::Sarvam { code, detected: false } } else { Plan::Cohere { detected: false } })
}

fn skip_if_cancelled(is_cancelled: &Arc<dyn Fn() -> bool + Send + Sync>) -> Result<()> {
    if is_cancelled() {
        Err(anyhow!("Transcription cancelled"))
    } else {
        Ok(())
    }
}

pub async fn run<R: Runtime>(
    app: &AppHandle<R>,
    p: Params,
    is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    progress: Progress,
) -> Result<Outcome> {
    progress("decoding", 5, "Decoding audio file...");
    let path = p.audio_path.clone();
    let decoded = tokio::task::spawn_blocking(move || decode_audio_file(&path))
        .await
        .map_err(|e| anyhow!("Decode task panicked: {}", e))??;
    let duration_seconds = decoded.duration_seconds;
    info!("Decoded audio: {:.2}s, {}Hz, {} channels", duration_seconds, decoded.sample_rate, decoded.channels);
    skip_if_cancelled(&is_cancelled)?;

    progress("decoding", 15, "Converting audio format...");
    let samples = tokio::task::spawn_blocking(move || decoded.to_whisper_format())
        .await
        .map_err(|e| anyhow!("Resample task panicked: {}", e))?;
    skip_if_cancelled(&is_cancelled)?;

    progress("vad", 20, "Detecting speech segments...");
    let (pg, cancel) = (progress.clone(), is_cancelled.clone());
    let segments = tokio::task::spawn_blocking(move || {
        get_speech_chunks_with_progress(&samples, VAD_REDEMPTION_TIME_MS, |pct, found| {
            pg("vad", 20 + (pct as f32 * 0.1) as u32, &format!("Detecting speech segments... {}% ({} found)", pct, found));
            !cancel()
        })
    })
    .await
    .map_err(|e| anyhow!("VAD task panicked: {}", e))?
    .map_err(|e| anyhow!("VAD processing failed: {}", e))?;
    skip_if_cancelled(&is_cancelled)?;
    let speech_secs: f64 = segments.iter().map(|s| (s.end_timestamp_ms - s.start_timestamp_ms) / 1000.0).sum();
    info!("VAD found {} speech segments, {:.1}s of speech in {:.1}s", segments.len(), speech_secs, duration_seconds);
    if segments.is_empty() {
        return Err(anyhow!(NO_SPEECH));
    }

    let plan = match explicit_plan(p.provider.as_deref()).or_else(|| picker_plan(p.language.as_deref())) {
        Some(plan) => plan,
        None => detect_plan(app, &p, &segments, &progress).await,
    };
    info!("Transcription plan: {:?}", plan);
    skip_if_cancelled(&is_cancelled)?;

    let mut outcome = match plan {
        Plan::Sarvam { code, detected } => sarvam_lines(app, &p, &segments, &code, detected, &is_cancelled, &progress).await,
        Plan::Cohere { detected } => on_device(app, &p, &segments, Plan::Cohere { detected }, &is_cancelled, &progress).await,
        other => on_device(app, &p, &segments, other, &is_cancelled, &progress).await,
    }?;
    outcome.duration_seconds = duration_seconds;
    Ok(outcome)
}

/// Language identification over windows of speech from across the recording.
async fn detect_plan<R: Runtime>(app: &AppHandle<R>, p: &Params, segments: &[SpeechSegment], progress: &Progress) -> Plan {
    let english = Plan::Cohere { detected: false };
    let allowed: Vec<String> = p.allowed_indic.iter().filter(|c| is_indic(c)).cloned().collect();
    if !p.detect || allowed.is_empty() {
        return english;
    }
    let Some(model) = lid::model_path(app) else {
        warn!("Language detection model is missing; transcribing as English");
        return english;
    };
    progress("detecting", 30, "Detecting the meeting language...");
    let windows = {
        let pieces: Vec<&[f32]> = segments.iter().map(|s| s.samples.as_slice()).collect();
        lid::speech_windows(&pieces)
    };
    let res = tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
        lid::detect_route(&windows, &model, &refs)
    })
    .await;
    match res {
        Ok(Ok(d)) => match d.route {
            lid::Route::Indic(code) => Plan::Sarvam { code, detected: true },
            lid::Route::English => Plan::Cohere { detected: true },
        },
        Ok(Err(e)) => {
            warn!("Language detection failed, transcribing as English: {}", e);
            english
        }
        Err(e) => {
            warn!("Language detection task failed, transcribing as English: {}", e);
            english
        }
    }
}

fn overall(done: usize, total: usize) -> u32 {
    35 + (55.0 * done as f32 / total.max(1) as f32) as u32
}

async fn sarvam_lines<R: Runtime>(
    app: &AppHandle<R>,
    p: &Params,
    segments: &[SpeechSegment],
    code: &str,
    detected: bool,
    is_cancelled: &Arc<dyn Fn() -> bool + Send + Sync>,
    progress: &Progress,
) -> Result<Outcome> {
    let keys = sarvam::KeyPool::global();
    if keys.is_empty() {
        return Err(anyhow!(sarvam::NOT_SET_UP));
    }
    let chunks = sarvam::plan_chunks(segments, &p.timeline);
    info!("Sarvam: {} chunks for {} speech segments ({} keys)", chunks.len(), segments.len(), keys.len());
    progress("transcribing", 35, "Transcribing the call... 0%");
    let db = app.try_state::<AppState>().map(|s| s.db_manager.pool().clone());
    let client = sarvam::client();
    let total = chunks.len();
    let cancel = is_cancelled.clone();
    let pg = progress.clone();
    let out = sarvam::transcribe_chunks(
        &client,
        sarvam::URL,
        keys,
        &sarvam::Timing::default(),
        chunks,
        code,
        db.as_ref(),
        &*cancel,
        &move |done, _| {
            pg("transcribing", overall(done, total), &format!("Transcribing the call... {}%", done * 100 / total.max(1)));
        },
    )
    .await
    .map_err(|e| anyhow!(e.to_string()))?;
    let note = (out.failed > 0).then(|| format!("{} of {} parts of the recording could not be transcribed.", out.failed, out.total));
    Ok(Outcome { lines: out.lines, duration_seconds: 0.0, language: code.to_string(), engine: sarvam::ENGINE, detected, note })
}

/// Cohere (default), Whisper or Parakeet, one speech segment at a time.
async fn on_device<R: Runtime>(
    app: &AppHandle<R>,
    p: &Params,
    segments: &[SpeechSegment],
    plan: Plan,
    is_cancelled: &Arc<dyn Fn() -> bool + Send + Sync>,
    progress: &Progress,
) -> Result<Outcome> {
    use crate::audio::retranscription::{get_or_init_parakeet, get_or_init_whisper};
    progress("transcribing", 33, "Loading transcription engine...");
    let (cohere_engine, whisper, parakeet) = match &plan {
        Plan::Cohere { .. } => (Some(cohere::engine_for(app).await?), None, None),
        Plan::Whisper => (None, Some(get_or_init_whisper(app, p.model.as_deref()).await?), None),
        Plan::Parakeet => (None, None, Some(get_or_init_parakeet(app, p.model.as_deref()).await?)),
        Plan::Sarvam { .. } => unreachable!("Sarvam has its own path"),
    };

    // Long speech is cut at quiet points; hard cuts lose words at the boundary.
    let mut pieces: Vec<SpeechSegment> = Vec::new();
    for seg in segments {
        if seg.samples.len() > MAX_SEGMENT_SAMPLES {
            pieces.extend(split_segment_at_silence(seg, MAX_SEGMENT_SAMPLES));
        } else {
            pieces.push(seg.clone());
        }
    }
    let total = pieces.len();
    info!("Transcribing {} segments", total);
    let mut lines: Vec<(String, f64, f64)> = Vec::new();
    for (i, seg) in pieces.iter().enumerate() {
        skip_if_cancelled(is_cancelled)?;
        progress("transcribing", overall(i, total), &format!("Transcribing the call... {}%", i * 100 / total.max(1)));
        if seg.samples.len() < 1600 {
            continue;
        }
        let text = if let Some(e) = &cohere_engine {
            cohere::transcribe_async(e.clone(), seg.samples.clone())
                .await
                .map_err(|e| anyhow!("Transcription failed on segment {}: {}", i, e))?
        } else if let Some(e) = &parakeet {
            e.transcribe_audio(seg.samples.clone()).await.map_err(|e| anyhow!("Parakeet failed on segment {}: {}", i, e))?
        } else {
            let lang = picker_language(p.language.as_deref());
            let (text, _, _) = whisper
                .as_ref()
                .expect("whisper engine")
                .transcribe_audio_with_confidence(seg.samples.clone(), lang)
                .await
                .map_err(|e| anyhow!("Whisper failed on segment {}: {}", i, e))?;
            text
        };
        if !text.trim().is_empty() {
            debug!("Segment {}/{}: {:.1}s transcribed", i + 1, total, (seg.end_timestamp_ms - seg.start_timestamp_ms) / 1000.0);
            lines.push((text, seg.start_timestamp_ms, seg.end_timestamp_ms));
        }
    }
    let (engine, detected) = match plan {
        Plan::Cohere { detected } => (cohere::PROVIDER, detected),
        Plan::Whisper => ("whisper", false),
        _ => ("parakeet", false),
    };
    if cohere_engine.is_some() {
        cohere::unload();
    }
    let language = match plan {
        Plan::Whisper => picker_language(p.language.as_deref()).unwrap_or_else(|| "en".into()),
        _ => "en".to_string(),
    };
    Ok(Outcome { lines, duration_seconds: 0.0, language, engine, detected, note: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_decides_before_detection() {
        assert_eq!(picker_plan(Some("ml")), Some(Plan::Sarvam { code: "ml".into(), detected: false }));
        assert_eq!(picker_plan(Some("ta-IN")), Some(Plan::Sarvam { code: "ta".into(), detected: false }));
        assert_eq!(picker_plan(Some("en")), Some(Plan::Cohere { detected: false }));
        assert_eq!(picker_plan(Some("de")), Some(Plan::Cohere { detected: false }));
        assert_eq!(picker_plan(Some("auto")), None);
        assert_eq!(picker_plan(Some("auto-translate")), None);
        assert_eq!(picker_plan(None), None);
    }

    #[test]
    fn only_named_engines_skip_routing() {
        assert_eq!(explicit_plan(Some("parakeet")), Some(Plan::Parakeet));
        assert_eq!(explicit_plan(Some("localWhisper")), Some(Plan::Whisper));
        assert_eq!(explicit_plan(Some("cohere")), None);
        assert_eq!(explicit_plan(None), None);
    }

    #[test]
    fn progress_runs_from_35_to_90() {
        assert_eq!(overall(0, 10), 35);
        assert_eq!(overall(10, 10), 90);
        assert_eq!(overall(0, 0), 35);
    }
}
