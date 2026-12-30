//! AIWAH: Sarvam Saaras (cloud) speech-to-text for Indian-language meetings, written in English.
//!
//! One REST call per chunk of at most 25 s (`POST /speech-to-text`, model `saaras:v4`,
//! `mode=translate`). Keys are compiled in (build.rs: `AIWAH_SARVAM_KEYS` or the git-ignored
//! `keys/sarvam.txt`) and all work at once: each
//! request goes to the usable key with the fewest requests in flight. A key that is invalid
//! (401/403), out of credits (402) or rate limited (429) is skipped for the rest of the session
//! (a rate limit only for a minute).

use crate::autorec::speakers::{self, Side, Window};
use crate::audio::vad::SpeechSegment;
use futures_util::StreamExt;
use serde::Deserialize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const ENGINE: &str = "sarvam";
pub const MODEL: &str = "saaras:v4";
pub const MODE: &str = "translate";
pub const URL: &str = "https://api.sarvam.ai/speech-to-text";
/// Pay-as-you-go price per audio minute in INR (Sarvam has no usage API, so cost is estimated).
pub const INR_PER_MINUTE: f64 = 0.49;
/// With speaker diarization (batch API); kept for reference, we do not use it.
#[allow(dead_code)]
pub const INR_PER_MINUTE_DIARIZED: f64 = 0.59;
pub const NOT_SET_UP: &str = "Indian-language transcription isn't set up in this build.";

const SAMPLE_RATE: usize = 16_000;
/// Sarvam's REST limit is about 30 s; stay under it (the silence splitter may add 1 s overlap).
pub const MAX_CHUNK_SAMPLES: usize = 25 * SAMPLE_RATE;
const MIN_CHUNK_SAMPLES: usize = SAMPLE_RATE / 4;
/// Requests in flight at once: two per key, between 4 and 10.
pub fn concurrency(keys: usize) -> usize {
    (keys * 2).clamp(4, 10)
}
const MAX_ATTEMPTS: u32 = 8;
/// A side change shorter than this is cross-talk, not a new speaker turn.
const MIN_RUN_SECS: f32 = 1.2;
/// More than one chunk in ten failing fails the whole transcript.
const MAX_FAILED_SHARE: usize = 10;

// ── Keys ──────────────────────────────────────────────────────────────────────

/// Split a comma- or newline-separated key list.
pub fn parse_keys(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in raw.split([',', '\n', '\r', ';']).map(str::trim).filter(|k| !k.is_empty()) {
        if !out.iter().any(|o| o == k) {
            out.push(k.to_string());
        }
    }
    out
}

/// Keys compiled into this build (written by build.rs).
pub fn compiled_keys() -> Vec<String> {
    parse_keys(include_str!(concat!(env!("OUT_DIR"), "/sarvam_keys.txt")))
}

/// Last four characters, the only part of a key ever shown or stored.
pub fn key_tail(key: &str) -> String {
    let n = key.chars().count();
    key.chars().skip(n.saturating_sub(4)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    NoCredits,
    Invalid,
    RateLimited,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::NoCredits => "no_credits",
            Status::Invalid => "invalid",
            Status::RateLimited => "rate_limited",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Slot {
    Usable,
    /// Invalid or out of credits: not used again this session.
    Down(Status),
    Cooling(Instant),
}

pub enum Pick {
    Key(usize, String),
    Wait(Duration),
    Exhausted,
}

pub struct KeyPool {
    keys: Vec<String>,
    slots: Mutex<Vec<Slot>>,
    /// Requests in flight per key.
    busy: Mutex<Vec<usize>>,
    /// Where the next tie is broken; turns go round the keys.
    turn: AtomicUsize,
}

impl KeyPool {
    pub fn new(keys: Vec<String>) -> Self {
        Self::starting_at(keys, 0)
    }

    fn starting_at(keys: Vec<String>, turn: usize) -> Self {
        let slots = vec![Slot::Usable; keys.len()];
        let busy = vec![0; keys.len()];
        Self { keys, slots: Mutex::new(slots), busy: Mutex::new(busy), turn: AtomicUsize::new(turn) }
    }

    /// The pool for this build's keys, shared by every transcription in the session. Each app
    /// starts at a different key, so teammates do not all begin on the first one.
    pub fn global() -> &'static KeyPool {
        static POOL: OnceLock<KeyPool> = OnceLock::new();
        POOL.get_or_init(|| {
            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as usize).unwrap_or(0);
            KeyPool::starting_at(compiled_keys(), seed ^ std::process::id() as usize)
        })
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// "Key 1 · …abcd" for each key, in order.
    pub fn labels(&self) -> Vec<(String, String)> {
        self.keys.iter().enumerate().map(|(i, k)| (key_tail(k), format!("Key {} \u{b7} \u{2026}{}", i + 1, key_tail(k)))).collect()
    }

    /// The usable key with the fewest requests in flight (taking turns on a tie), so every key
    /// works at once. The caller gives it back with `release`.
    pub fn pick(&self) -> Pick {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let n = slots.len();
        let start = self.turn.fetch_add(1, Ordering::Relaxed) % n.max(1);
        let now = Instant::now();
        let mut soonest: Option<Duration> = None;
        let mut best: Option<usize> = None;
        for step in 0..n {
            let i = (start + step) % n;
            if let Slot::Cooling(until) = slots[i] {
                if now >= until {
                    slots[i] = Slot::Usable;
                } else {
                    let left = until - now;
                    soonest = Some(soonest.map_or(left, |s| s.min(left)));
                }
            }
            if matches!(slots[i], Slot::Usable) && best.map_or(true, |b| busy[i] < busy[b]) {
                best = Some(i);
            }
        }
        if let Some(i) = best {
            busy[i] += 1;
            return Pick::Key(i, self.keys[i].clone());
        }
        match soonest {
            Some(d) => Pick::Wait(d),
            None => Pick::Exhausted,
        }
    }

    /// A request on key `index` is over.
    pub fn release(&self, index: usize) {
        if let Some(b) = self.busy.lock().unwrap_or_else(|e| e.into_inner()).get_mut(index) {
            *b = b.saturating_sub(1);
        }
    }

    /// What this session has learned about key `index` (None: nothing bad).
    pub fn session_status(&self, index: usize) -> Option<Status> {
        match self.slots.lock().unwrap_or_else(|e| e.into_inner()).get(index)? {
            Slot::Down(s) => Some(*s),
            Slot::Cooling(until) if Instant::now() < *until => Some(Status::RateLimited),
            _ => None,
        }
    }

    fn mark(&self, index: usize, slot: Slot) {
        if let Some(s) = self.slots.lock().unwrap_or_else(|e| e.into_inner()).get_mut(index) {
            *s = slot;
        }
    }

    /// Why no key can be used (for the error shown to the user).
    fn exhausted_message(&self) -> String {
        let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let all = |st: Status| slots.iter().all(|s| matches!(s, Slot::Down(d) if *d == st));
        if all(Status::Invalid) {
            "Sarvam did not accept the API keys in this build.".to_string()
        } else if all(Status::NoCredits) {
            "The Sarvam accounts have no credits left.".to_string()
        } else {
            "None of the Sarvam keys in this build can be used (invalid or out of credits).".to_string()
        }
    }
}

/// Gives a picked key back when its request is over, however it ended.
struct Lease<'a> {
    pool: &'a KeyPool,
    index: usize,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.pool.release(self.index);
    }
}

// ── Requests ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum SarvamError {
    NotSetUp,
    /// Every key is invalid, out of credits, or rate limited for good.
    KeysUnusable(String),
    Failed(String),
}

impl SarvamError {
    /// No point trying the remaining chunks.
    pub fn is_fatal(&self) -> bool {
        !matches!(self, SarvamError::Failed(_))
    }
}

impl std::fmt::Display for SarvamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SarvamError::NotSetUp => write!(f, "{}", NOT_SET_UP),
            SarvamError::KeysUnusable(m) | SarvamError::Failed(m) => write!(f, "{}", m),
        }
    }
}

impl std::error::Error for SarvamError {}

/// Waiting times; tests shrink them.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// First wait after a network error or 5xx; doubles each time.
    pub retry_base: Duration,
    /// How long a rate-limited key rests.
    pub rate_cooldown: Duration,
    /// Longest single wait for a cooling key.
    pub max_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { retry_base: Duration::from_secs(2), rate_cooldown: Duration::from_secs(60), max_wait: Duration::from_secs(65) }
    }
}

/// One request's effect on a key, for the usage panel.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageEvent {
    pub key_tail: String,
    pub status: Status,
    /// Audio billed (only on success).
    pub seconds: f64,
}

#[derive(Debug, Deserialize)]
struct Reply {
    transcript: String,
    language_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub text: String,
    pub language: Option<String>,
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Sarvam language code for an Indian-language code ("ml" -> "ml-IN"); "unknown" lets Sarvam detect.
pub fn language_code(code: &str) -> String {
    let base = code.trim().to_ascii_lowercase();
    let base = base.split(['-', '_']).next().unwrap_or("");
    let base = if base == "or" { "od" } else { base };
    if base.is_empty() || base == "auto" {
        "unknown".to_string()
    } else {
        format!("{}-IN", base)
    }
}

/// 16 kHz mono f32 samples as a 16-bit PCM WAV file.
pub fn wav_bytes(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&32_000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

/// Transcribe one chunk (at most ~30 s) into English. Walks the keys, backs off on 5xx and
/// network errors, and reports every request's effect on its key.
pub async fn transcribe_chunk(
    client: &reqwest::Client,
    url: &str,
    pool: &KeyPool,
    timing: &Timing,
    samples: &[f32],
    language: &str,
) -> (Result<Clip, SarvamError>, Vec<UsageEvent>) {
    let mut events = Vec::new();
    if pool.is_empty() {
        return (Err(SarvamError::NotSetUp), events);
    }
    let seconds = samples.len() as f64 / SAMPLE_RATE as f64;
    let wav = wav_bytes(samples);
    let lang = language_code(language);
    let mut net_failures = 0u32;
    let mut last = String::from("Sarvam did not answer.");

    for _ in 0..MAX_ATTEMPTS {
        let (index, key) = match pool.pick() {
            Pick::Key(i, k) => (i, k),
            Pick::Wait(d) => {
                tokio::time::sleep(d.min(timing.max_wait)).await;
                continue;
            }
            Pick::Exhausted => return (Err(SarvamError::KeysUnusable(pool.exhausted_message())), events),
        };
        let _lease = Lease { pool, index };
        let tail = key_tail(&key);
        let part = match reqwest::multipart::Part::bytes(wav.clone()).file_name("chunk.wav").mime_str("audio/wav") {
            Ok(p) => p,
            Err(e) => return (Err(SarvamError::Failed(e.to_string())), events),
        };
        let form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("model", MODEL)
            .text("mode", MODE)
            .text("language_code", lang.clone());
        let resp = match client.post(url).header("api-subscription-key", &key).multipart(form).send().await {
            Ok(r) => r,
            Err(e) => {
                last = format!("Could not reach Sarvam: {}", e);
                backoff(timing, &mut net_failures).await;
                continue;
            }
        };
        let status = resp.status().as_u16();
        match status {
            200 => {
                let body: Reply = match resp.json().await {
                    Ok(b) => b,
                    Err(e) => return (Err(SarvamError::Failed(format!("Unexpected reply from Sarvam: {}", e))), events),
                };
                events.push(UsageEvent { key_tail: tail, status: Status::Ok, seconds });
                let language = body.language_code.and_then(|c| c.split('-').next().map(str::to_ascii_lowercase)).filter(|c| !c.is_empty());
                return (Ok(Clip { text: body.transcript.trim().to_string(), language }), events);
            }
            401 | 403 => {
                pool.mark(index, Slot::Down(Status::Invalid));
                events.push(UsageEvent { key_tail: tail, status: Status::Invalid, seconds: 0.0 });
            }
            402 => {
                pool.mark(index, Slot::Down(Status::NoCredits));
                events.push(UsageEvent { key_tail: tail, status: Status::NoCredits, seconds: 0.0 });
            }
            429 => {
                pool.mark(index, Slot::Cooling(Instant::now() + timing.rate_cooldown));
                events.push(UsageEvent { key_tail: tail, status: Status::RateLimited, seconds: 0.0 });
                last = "Sarvam is rate limiting requests.".to_string();
            }
            500..=599 => {
                last = format!("Sarvam is busy (HTTP {}).", status);
                backoff(timing, &mut net_failures).await;
            }
            _ => {
                let detail = resp.text().await.unwrap_or_default();
                return (
                    Err(SarvamError::Failed(format!("Sarvam rejected the audio (HTTP {}): {}", status, detail.chars().take(200).collect::<String>()))),
                    events,
                );
            }
        }
    }
    (Err(SarvamError::Failed(last)), events)
}

async fn backoff(timing: &Timing, failures: &mut u32) {
    let wait = timing.retry_base.saturating_mul(1 << (*failures).min(4));
    *failures += 1;
    tokio::time::sleep(wait).await;
}

// ── Chunking ──────────────────────────────────────────────────────────────────

/// Audio sent in one request, with its place on the recording timeline.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub start_ms: f64,
    pub end_ms: f64,
    pub samples: Vec<f32>,
}

/// Times (recording seconds) inside `start..end` where the speaking side changes and stays
/// changed for at least `MIN_RUN_SECS`. Silent windows take the side of their neighbours.
pub fn side_boundaries(timeline: &[Window], start: f32, end: f32) -> Vec<f32> {
    struct Run {
        side: Side,
        from: f32,
        to: f32,
    }
    let mut runs: Vec<Run> = Vec::new();
    for w in timeline.iter().filter(|w| w.t + w.len > start && w.t < end) {
        let Some(side) = speakers::window_side(w) else { continue };
        match runs.last_mut() {
            Some(r) if r.side == side => r.to = w.t + w.len,
            _ => runs.push(Run { side, from: w.t, to: w.t + w.len }),
        }
    }
    // A short run is cross-talk: fold it into the run before it (or after it, at the start).
    let mut merged: Vec<Run> = Vec::new();
    for run in runs {
        match merged.last_mut() {
            Some(last) if last.side == run.side => last.to = run.to,
            Some(last) if run.to - run.from < MIN_RUN_SECS => last.to = run.to,
            _ => merged.push(run),
        }
    }
    if merged.len() > 1 && merged[0].to - merged[0].from < MIN_RUN_SECS {
        merged.remove(0);
    }
    merged.iter().skip(1).map(|r| r.from).filter(|t| *t > start && *t < end).collect()
}

fn quietest_near(samples: &[f32], centre: usize) -> usize {
    const FRAME: usize = SAMPLE_RATE / 20;
    const RADIUS: usize = SAMPLE_RATE * 3 / 10;
    let from = centre.saturating_sub(RADIUS);
    let to = (centre + RADIUS).min(samples.len());
    if to < from + FRAME {
        return centre.min(samples.len());
    }
    let (mut best, mut best_e, mut pos) = (centre, f32::MAX, from);
    while pos + FRAME <= to {
        let e: f32 = samples[pos..pos + FRAME].iter().map(|s| s * s).sum();
        if e < best_e {
            best_e = e;
            best = pos + FRAME / 2;
        }
        pos += FRAME / 2;
    }
    best
}

/// Cut speech into chunks of at most 25 s at quiet points, never across a mic/system side
/// change (so a chunk is one person's turn and its line can be labelled "me" or "them").
pub fn plan_chunks(segments: &[SpeechSegment], timeline: &[Window]) -> Vec<Chunk> {
    let mut out = Vec::new();
    for seg in segments {
        let n = seg.samples.len();
        if n < MIN_CHUNK_SAMPLES {
            continue;
        }
        let seg_start_s = (seg.start_timestamp_ms / 1000.0) as f32;
        let seg_end_s = (seg.end_timestamp_ms / 1000.0) as f32;
        let ms_per_sample = (seg.end_timestamp_ms - seg.start_timestamp_ms) / n as f64;
        let mut cuts: Vec<usize> = side_boundaries(timeline, seg_start_s, seg_end_s)
            .into_iter()
            .map(|t| (((t - seg_start_s) as f64) * SAMPLE_RATE as f64).round() as usize)
            .filter(|i| *i > MIN_CHUNK_SAMPLES && *i + MIN_CHUNK_SAMPLES < n)
            .map(|i| quietest_near(&seg.samples, i))
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut bounds = vec![0usize];
        bounds.extend(cuts);
        bounds.push(n);
        for w in bounds.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b <= a || b - a < MIN_CHUNK_SAMPLES {
                continue;
            }
            let piece = SpeechSegment {
                samples: seg.samples[a..b].to_vec(),
                start_timestamp_ms: seg.start_timestamp_ms + a as f64 * ms_per_sample,
                end_timestamp_ms: seg.start_timestamp_ms + b as f64 * ms_per_sample,
                confidence: seg.confidence,
            };
            for sub in crate::audio::common::split_segment_at_silence(&piece, MAX_CHUNK_SAMPLES) {
                if sub.samples.len() >= MIN_CHUNK_SAMPLES {
                    out.push(Chunk { start_ms: sub.start_timestamp_ms, end_ms: sub.end_timestamp_ms, samples: sub.samples });
                }
            }
        }
    }
    out
}

// ── Whole recording ───────────────────────────────────────────────────────────

pub struct Transcribed {
    /// (English text, start_ms, end_ms) per chunk, in time order.
    pub lines: Vec<(String, f64, f64)>,
    pub failed: usize,
    pub total: usize,
}

/// Transcribe every chunk (a few at a time, results kept in order). A fatal error (no keys,
/// all keys unusable) stops at once; other chunk failures are counted, and too many of them
/// fail the whole transcript.
pub async fn transcribe_chunks(
    client: &reqwest::Client,
    url: &str,
    pool: &KeyPool,
    timing: &Timing,
    chunks: Vec<Chunk>,
    language: &str,
    db: Option<&sqlx::SqlitePool>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Transcribed, SarvamError> {
    if pool.is_empty() {
        return Err(SarvamError::NotSetUp);
    }
    let total = chunks.len();
    let mut lines = Vec::new();
    let mut failed = 0usize;
    let mut done = 0usize;
    let mut last_error = None;
    let mut stream = futures_util::stream::iter(chunks.into_iter())
        .map(|c| async move {
            if is_cancelled() {
                return (c, None);
            }
            let (res, events) = transcribe_chunk(client, url, pool, timing, &c.samples, language).await;
            (c, Some((res, events)))
        })
        .buffered(concurrency(pool.len()));
    while let Some((chunk, outcome)) = stream.next().await {
        let Some((res, events)) = outcome else { return Err(SarvamError::Failed("Transcription cancelled".into())) };
        if let Some(db) = db {
            for e in &events {
                crate::speech_models::sarvam_usage::record(db, e).await;
            }
        }
        match res {
            Ok(clip) => {
                if !clip.text.is_empty() {
                    lines.push((clip.text, chunk.start_ms, chunk.end_ms));
                }
            }
            Err(e) if e.is_fatal() => return Err(e),
            Err(e) => {
                failed += 1;
                last_error = Some(e);
            }
        }
        done += 1;
        on_progress(done, total);
    }
    if failed * MAX_FAILED_SHARE > total {
        let why = last_error.map(|e| e.to_string()).unwrap_or_default();
        return Err(SarvamError::Failed(format!("{} of {} parts of the recording could not be transcribed. {}", failed, total, why).trim().to_string()));
    }
    Ok(Transcribed { lines, failed, total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn fast() -> Timing {
        Timing { retry_base: Duration::from_millis(5), rate_cooldown: Duration::from_millis(80), max_wait: Duration::from_millis(200) }
    }

    /// A local server that answers each request with the next scripted (status, body) and
    /// records the `api-subscription-key` it saw. The last entry repeats.
    async fn mock(script: Vec<(u16, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/speech-to-text", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            let mut n = 0usize;
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let (status, body) = script[n.min(script.len() - 1)];
                n += 1;
                let seen = seen2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 8192];
                    let mut header_end = None;
                    while header_end.is_none() {
                        let k = sock.read(&mut tmp).await.unwrap_or(0);
                        if k == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..k]);
                        header_end = buf.windows(4).position(|w| w == b"\r\n\r\n");
                    }
                    let head_len = header_end.unwrap() + 4;
                    let head = String::from_utf8_lossy(&buf[..head_len]).to_string();
                    let lower = head.to_ascii_lowercase();
                    let key = lower
                        .lines()
                        .find_map(|l| l.strip_prefix("api-subscription-key:").map(|v| v.trim().to_string()))
                        .unwrap_or_default();
                    seen.lock().unwrap().push(key);
                    if let Some(len) = lower.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())) {
                        while buf.len() < head_len + len {
                            let k = sock.read(&mut tmp).await.unwrap_or(0);
                            if k == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..k]);
                        }
                    } else {
                        while !buf.ends_with(b"0\r\n\r\n") {
                            let k = sock.read(&mut tmp).await.unwrap_or(0);
                            if k == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..k]);
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status,
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (url, seen)
    }

    const OK: &str = r#"{"request_id":"r","transcript":" Hello there ","language_code":"ml-IN"}"#;

    fn clip() -> Vec<f32> {
        vec![0.1; SAMPLE_RATE * 2]
    }

    #[test]
    fn keys_are_split_trimmed_and_deduplicated() {
        assert_eq!(parse_keys("a, b\nc\r\n a ;;"), vec!["a", "b", "c"]);
        assert!(parse_keys("  \n ").is_empty());
        assert_eq!(key_tail("sk_abcdef1234"), "1234");
        assert_eq!(key_tail("ab"), "ab");
    }

    #[test]
    fn language_codes() {
        assert_eq!(language_code("ml"), "ml-IN");
        assert_eq!(language_code("ta-IN"), "ta-IN");
        assert_eq!(language_code("or"), "od-IN");
        assert_eq!(language_code("auto"), "unknown");
    }

    #[test]
    fn wav_header_is_valid() {
        let w = wav_bytes(&[0.0, 1.0, -1.0]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(w.len(), 50);
        assert_eq!(i16::from_le_bytes(w[46..48].try_into().unwrap()), i16::MAX);
    }

    #[tokio::test]
    async fn no_keys_means_not_set_up() {
        let pool = KeyPool::new(vec![]);
        let (res, ev) = transcribe_chunk(&client(), "http://127.0.0.1:1/x", &pool, &fast(), &clip(), "ml").await;
        assert_eq!(res, Err(SarvamError::NotSetUp));
        assert!(ev.is_empty());
        assert!(SarvamError::NotSetUp.to_string().contains("isn't set up in this build"));
    }

    #[tokio::test]
    async fn success_returns_text_language_and_billed_seconds() {
        let (url, seen) = mock(vec![(200, OK)]).await;
        let pool = KeyPool::new(vec!["key-one-1111".into()]);
        let (res, ev) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ml").await;
        let c = res.unwrap();
        assert_eq!(c.text, "Hello there");
        assert_eq!(c.language.as_deref(), Some("ml"));
        assert_eq!(ev, vec![UsageEvent { key_tail: "1111".into(), status: Status::Ok, seconds: 2.0 }]);
        assert_eq!(seen.lock().unwrap().as_slice(), ["key-one-1111"]);
    }

    #[tokio::test]
    async fn invalid_and_empty_keys_are_skipped_and_remembered() {
        let (url, seen) = mock(vec![(401, "{}"), (402, "{}"), (200, OK), (200, OK)]).await;
        let pool = KeyPool::new(vec!["bad-key-aaaa".into(), "broke-key-bbbb".into(), "good-key-cccc".into()]);
        let (res, ev) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ta").await;
        assert_eq!(res.unwrap().text, "Hello there");
        assert_eq!(ev.iter().map(|e| e.status).collect::<Vec<_>>(), vec![Status::Invalid, Status::NoCredits, Status::Ok]);
        // The next chunk goes straight to the good key.
        let (res, _) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ta").await;
        assert!(res.is_ok());
        assert_eq!(seen.lock().unwrap().as_slice(), ["bad-key-aaaa", "broke-key-bbbb", "good-key-cccc", "good-key-cccc"]);
    }

    #[tokio::test]
    async fn all_keys_down_is_a_fatal_clear_error() {
        let (url, _) = mock(vec![(402, "{}")]).await;
        let pool = KeyPool::new(vec!["one-1111".into(), "two-2222".into()]);
        let (res, _) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "hi").await;
        let err = res.unwrap_err();
        assert!(err.is_fatal());
        assert!(err.to_string().contains("no credits"));
    }

    #[tokio::test]
    async fn rate_limit_moves_to_the_next_key_then_recovers() {
        let (url, seen) = mock(vec![(429, "{}"), (200, OK), (429, "{}")]).await;
        let pool = KeyPool::new(vec!["only-1111".into()]);
        // One key: rate limited, rests for the cooldown, then works again.
        let (res, ev) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ml").await;
        assert!(res.is_ok());
        assert_eq!(ev[0].status, Status::RateLimited);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn server_errors_retry_with_backoff() {
        let (url, seen) = mock(vec![(503, "{}"), (500, "{}"), (200, OK)]).await;
        let pool = KeyPool::new(vec!["k-1111".into()]);
        let (res, ev) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ml").await;
        assert!(res.is_ok());
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(ev.len(), 1); // failed server attempts do not count against a key
    }

    #[tokio::test]
    async fn bad_request_is_not_retried() {
        let (url, seen) = mock(vec![(400, r#"{"error":{"message":"bad audio"}}"#)]).await;
        let pool = KeyPool::new(vec!["k-1111".into()]);
        let (res, _) = transcribe_chunk(&client(), &url, &pool, &fast(), &clip(), "ml").await;
        let err = res.unwrap_err();
        assert!(!err.is_fatal());
        assert!(err.to_string().contains("400"));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn requests_are_spread_over_every_usable_key() {
        let pool = KeyPool::new(vec!["a-1111".into(), "b-2222".into(), "c-3333".into()]);
        let take = || match pool.pick() {
            Pick::Key(i, _) => i,
            _ => panic!("no key"),
        };
        // Three requests at once: one per key; a fourth shares the next key in turn.
        assert_eq!([take(), take(), take(), take()], [0, 1, 2, 0]);
        pool.release(1);
        pool.release(2);
        // The least busy key comes first.
        assert_eq!(take(), 1);
        // A key that is down is never picked, however idle.
        pool.mark(2, Slot::Down(Status::Invalid));
        pool.release(0);
        pool.release(0);
        pool.release(1);
        let picked: Vec<usize> = (0..4).map(|_| take()).collect();
        assert!(picked.iter().all(|&i| i != 2), "{:?}", picked);
        assert_eq!(picked.iter().filter(|&&i| i == 0).count(), 2);
    }

    #[test]
    fn more_keys_allow_more_requests_at_once() {
        assert_eq!(concurrency(1), 4);
        assert_eq!(concurrency(2), 4);
        assert_eq!(concurrency(3), 6);
        assert_eq!(concurrency(5), 10);
        assert_eq!(concurrency(8), 10);
    }

    #[tokio::test]
    async fn five_keys_work_at_the_same_time() {
        let (url, seen) = mock(vec![(200, OK)]).await;
        let keys: Vec<String> = (1..=5).map(|i| format!("key-{i}{i}{i}{i}")).collect();
        let pool = KeyPool::new(keys.clone());
        let out = transcribe_chunks(&client(), &url, &pool, &fast(), chunks(10), "ml", None, &|| false, &|_, _| {}).await.unwrap();
        assert_eq!(out.lines.len(), 10);
        let seen = seen.lock().unwrap().clone();
        for k in &keys {
            assert_eq!(seen.iter().filter(|s| s == &k).count(), 2, "{k} in {seen:?}");
        }
        // Every key is free again once the chunks are done.
        assert!(pool.busy.lock().unwrap().iter().all(|&b| b == 0));
    }

    fn chunks(n: usize) -> Vec<Chunk> {
        (0..n).map(|i| Chunk { start_ms: i as f64 * 3000.0, end_ms: i as f64 * 3000.0 + 2000.0, samples: clip() }).collect()
    }

    #[tokio::test]
    async fn chunks_keep_their_times_and_order() {
        let (url, _) = mock(vec![(200, OK)]).await;
        let pool = KeyPool::new(vec!["k-1111".into()]);
        let out = transcribe_chunks(&client(), &url, &pool, &fast(), chunks(6), "ml", None, &|| false, &|_, _| {}).await.unwrap();
        assert_eq!(out.lines.len(), 6);
        assert_eq!(out.failed, 0);
        let starts: Vec<f64> = out.lines.iter().map(|l| l.1).collect();
        assert_eq!(starts, vec![0.0, 3000.0, 6000.0, 9000.0, 12000.0, 15000.0]);
    }

    #[tokio::test]
    async fn a_few_failed_chunks_are_tolerated_but_many_fail_the_transcript() {
        let (url, _) = mock(vec![(400, "{}")]).await;
        let pool = KeyPool::new(vec!["k-1111".into()]);
        let err = transcribe_chunks(&client(), &url, &pool, &fast(), chunks(4), "ml", None, &|| false, &|_, _| {}).await;
        assert!(err.is_err());
        // 1 failure in 12 chunks is under the limit (the mock answers 400 once, then 200).
        let (url, _) = mock(vec![(400, "{}"), (200, OK)]).await;
        let pool = KeyPool::new(vec!["k-1111".into()]);
        let ok = transcribe_chunks(&client(), &url, &pool, &fast(), chunks(12), "ml", None, &|| false, &|_, _| {}).await.unwrap();
        assert_eq!((ok.failed, ok.lines.len()), (1, 11));
    }

    fn win(t: f32, mic: f32, sys: f32) -> Window {
        Window { t, len: 0.6, mic, sys }
    }

    /// Me for 0..10 s, then them for 10..20 s.
    fn two_sides() -> Vec<Window> {
        (0..34).map(|i| {
            let t = i as f32 * 0.6;
            if t < 10.0 { win(t, 0.2, 0.0) } else { win(t, 0.0, 0.2) }
        }).collect()
    }

    fn seg(secs: f32, start_s: f32, gap_at: Option<f32>) -> SpeechSegment {
        let n = (secs * SAMPLE_RATE as f32) as usize;
        let mut samples = vec![0.3f32; n];
        if let Some(g) = gap_at {
            let c = (g * SAMPLE_RATE as f32) as usize;
            for s in samples[c - 400..c + 400].iter_mut() {
                *s = 0.0;
            }
        }
        SpeechSegment { samples, start_timestamp_ms: start_s as f64 * 1000.0, end_timestamp_ms: (start_s + secs) as f64 * 1000.0, confidence: 1.0 }
    }

    #[test]
    fn a_side_change_splits_a_chunk_at_the_quiet_point() {
        let chunks = plan_chunks(&[seg(20.0, 0.0, Some(10.1))], &two_sides());
        assert_eq!(chunks.len(), 2);
        assert!((chunks[0].end_ms - 10_100.0).abs() < 200.0, "cut at {}", chunks[0].end_ms);
        assert_eq!(chunks[0].end_ms, chunks[1].start_ms);
    }

    #[test]
    fn short_cross_talk_does_not_split() {
        let mut tl = two_sides();
        // 0.6 s of "them" inside my turn is cross-talk.
        tl[5] = win(3.0, 0.0, 0.2);
        let b = side_boundaries(&tl, 0.0, 20.0);
        assert_eq!(b.len(), 1);
        assert!((b[0] - 10.2).abs() < 0.7);
    }

    #[test]
    fn long_one_sided_speech_is_cut_to_25_seconds_or_less() {
        let tl: Vec<Window> = (0..110).map(|i| win(i as f32 * 0.6, 0.2, 0.0)).collect();
        let chunks = plan_chunks(&[seg(60.0, 0.0, Some(24.0))], &tl);
        assert!(chunks.len() >= 3);
        for c in &chunks {
            assert!(c.samples.len() <= MAX_CHUNK_SAMPLES + SAMPLE_RATE, "{} samples", c.samples.len());
        }
        assert_eq!(chunks.first().unwrap().start_ms, 0.0);
        assert!((chunks.last().unwrap().end_ms - 60_000.0).abs() < 1.0);
    }

    #[test]
    fn no_timeline_still_chunks_by_silence() {
        let chunks = plan_chunks(&[seg(40.0, 5.0, Some(24.0))], &[]);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| c.samples.len() <= MAX_CHUNK_SAMPLES + SAMPLE_RATE));
    }
}
