//! Spoken language identification used to route a recording to Cohere (English and other
//! languages) or Sarvam (Indian languages). Uses whisper.cpp's language detector (encoder
//! pass only, no decoding) on a multilingual ggml model, over several ~30 s windows of speech
//! taken from across the whole recording so code-mixed meetings (Tanglish, Manglish,
//! Hinglish) are judged on more than their opening seconds.

use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, Runtime};
use whisper_rs::{WhisperContext, WhisperContextParameters};

/// (language code, English name) of the Indian languages Sarvam transcribes.
pub const SUPPORTED: &[(&str, &str)] = &[
    ("as", "Assamese"),
    ("bn", "Bengali"),
    ("brx", "Bodo"),
    ("doi", "Dogri"),
    ("gu", "Gujarati"),
    ("hi", "Hindi"),
    ("kn", "Kannada"),
    ("kok", "Konkani"),
    ("ks", "Kashmiri"),
    ("mai", "Maithili"),
    ("ml", "Malayalam"),
    ("mni", "Manipuri"),
    ("mr", "Marathi"),
    ("ne", "Nepali"),
    ("or", "Odia"),
    ("pa", "Punjabi"),
    ("sa", "Sanskrit"),
    ("sat", "Santali"),
    ("sd", "Sindhi"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("ur", "Urdu"),
];

const SAMPLE_RATE: usize = 16_000;
const WINDOW: usize = 30 * SAMPLE_RATE;
/// Windows shorter than this are too short to identify anything.
const MIN_WINDOW: usize = SAMPLE_RATE; // 1 s
/// At most this many windows are checked.
pub const MAX_WINDOWS: usize = 8;
/// One window per this much speech (so a 6-minute call gets 8).
const SPEECH_PER_WINDOW: usize = 45 * SAMPLE_RATE;
/// An Indian language owning at least this share of windows routes the meeting to Sarvam.
pub const INDIC_SHARE_THRESHOLD: f32 = 0.25;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    English,
    Indic(String),
}

/// Reusable detector (loading the ggml model is the expensive part).
pub struct LangDetector {
    ctx: WhisperContext,
}

impl LangDetector {
    pub fn new(model_path: &Path) -> Result<Self> {
        let params = WhisperContextParameters {
            use_gpu: false,
            ..Default::default()
        };
        let ctx = WhisperContext::new_with_params(&model_path.to_string_lossy(), params)
            .map_err(|e| anyhow!("Failed to load language-id model: {}", e))?;
        Ok(Self { ctx })
    }

    /// Language probabilities for (up to) the first 30 s of `samples`, sorted descending.
    pub fn detect(&self, samples_16k_mono: &[f32]) -> Result<Vec<(String, f32)>> {
        let take = samples_16k_mono.len().min(WINDOW);
        if take < MIN_WINDOW {
            return Err(anyhow!("Audio too short for language identification"));
        }
        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| anyhow!("whisper state: {}", e))?;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(8))
            .unwrap_or(2);
        state
            .pcm_to_mel(&samples_16k_mono[..take], threads)
            .map_err(|e| anyhow!("whisper mel: {}", e))?;
        let (_, probs) = state
            .lang_detect(0, threads)
            .map_err(|e| anyhow!("whisper lang_detect: {}", e))?;
        let mut out: Vec<(String, f32)> = probs
            .iter()
            .enumerate()
            .filter_map(|(id, &p)| whisper_rs::get_lang_str(id as i32).map(|c| (c.to_string(), p)))
            .collect();
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(out)
    }

    /// Probabilities for each window (windows too short to identify are skipped).
    pub fn detect_windows(&self, windows: &[Vec<f32>]) -> Result<Vec<Vec<(String, f32)>>> {
        let mut result = Vec::new();
        for (i, w) in windows.iter().enumerate() {
            if w.len() < MIN_WINDOW {
                continue;
            }
            let probs = self.detect(w)?;
            log::debug!(
                "Language window {}/{}: {}",
                i + 1,
                windows.len(),
                probs.iter().take(3).map(|(c, p)| format!("{} {:.2}", c, p)).collect::<Vec<_>>().join(", ")
            );
            result.push(probs);
        }
        if result.is_empty() {
            return Err(anyhow!("Audio too short for language identification"));
        }
        Ok(result)
    }
}

/// Multilingual whisper.cpp models usable for language id, best-suited first.
/// (`.en` models cannot identify languages and are never used.)
const LID_MODEL_CANDIDATES: &[&str] = &[
    "ggml-base.bin",
    "ggml-base-q5_1.bin",
    "ggml-small.bin",
    "ggml-small-q5_1.bin",
    "ggml-tiny.bin",
    "ggml-tiny-q5_1.bin",
    "ggml-medium.bin",
    "ggml-medium-q5_0.bin",
    "ggml-large-v3-turbo.bin",
    "ggml-large-v3-turbo-q5_0.bin",
    "ggml-large-v3.bin",
    "ggml-large-v3-q5_0.bin",
];

/// Find an already-downloaded multilingual Whisper model under `<app_data>/models`
/// (the folder the Whisper engine downloads into) or its `whisper` subfolder.
pub fn find_model(app_data_dir: &Path) -> Option<PathBuf> {
    let root = app_data_dir.join("models");
    for dir in [root.clone(), root.join("whisper")] {
        for name in LID_MODEL_CANDIDATES {
            let p = dir.join(name);
            if p.is_file() && std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

/// Language-id model path for this app install, if one is available.
pub fn model_path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    find_model(&app.path().app_data_dir().ok()?)
}

/// Window layout over `total` samples of speech: (start, length) pairs, evenly spaced over
/// the whole recording, one window per ~45 s of speech (1 to 8 windows) of 30 s each.
pub fn window_layout(total: usize) -> Vec<(usize, usize)> {
    if total <= WINDOW {
        return vec![(0, total)];
    }
    let n = (total / SPEECH_PER_WINDOW).clamp(2, MAX_WINDOWS);
    let last_start = total - WINDOW;
    (0..n).map(|i| (last_start * i / (n - 1), WINDOW)).collect()
}

/// Cut the speech windows out of `pieces` (speech segments in time order, silence already
/// removed) as if they were one continuous stream.
pub fn speech_windows(pieces: &[&[f32]]) -> Vec<Vec<f32>> {
    let total: usize = pieces.iter().map(|p| p.len()).sum();
    window_layout(total)
        .into_iter()
        .map(|(start, len)| {
            let (mut out, mut pos) = (Vec::with_capacity(len), 0usize);
            for p in pieces {
                let end = pos + p.len();
                if end > start && pos < start + len {
                    let a = start.saturating_sub(pos);
                    let b = (start + len - pos).min(p.len());
                    out.extend_from_slice(&p[a..b]);
                }
                pos = end;
                if pos >= start + len {
                    break;
                }
            }
            out
        })
        .collect()
}

/// What detection decided, with the numbers behind it (for the log).
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub route: Route,
    pub windows: usize,
    /// Windows won by each allowed Indian language, most first.
    pub wins: Vec<(String, usize)>,
}

/// Decide English vs Indian from per-window probability lists (as returned by `detect`).
///
/// Each window is won by the most probable of {"en"} and `allowed_indic`. An Indian language
/// routes the meeting to Sarvam when it wins at least `INDIC_SHARE_THRESHOLD` of the windows
/// (code-mixed speech keeps English winning some windows); the one that wins most is chosen,
/// ties broken by total probability.
pub fn route_windows(window_probs: &[Vec<(String, f32)>], allowed_indic: &[&str]) -> Decision {
    let n = window_probs.len();
    let p = |w: &Vec<(String, f32)>, code: &str| w.iter().find(|(c, _)| c == code).map(|(_, p)| *p).unwrap_or(0.0);
    let mut wins: Vec<(String, usize, f32)> = allowed_indic.iter().map(|c| (c.to_string(), 0usize, 0.0f32)).collect();
    for w in window_probs {
        let mut best = ("en", p(w, "en"));
        for &code in allowed_indic {
            let pr = p(w, code);
            if pr > best.1 {
                best = (code, pr);
            }
        }
        if let Some(e) = wins.iter_mut().find(|e| e.0 == best.0) {
            e.1 += 1;
        }
    }
    for e in wins.iter_mut() {
        e.2 = window_probs.iter().map(|w| p(w, &e.0)).sum();
    }
    wins.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal)));
    let route = match wins.first() {
        Some((code, count, _)) if n > 0 && *count as f32 / n as f32 >= INDIC_SHARE_THRESHOLD => Route::Indic(code.clone()),
        _ => Route::English,
    };
    Decision { route, windows: n, wins: wins.into_iter().filter(|e| e.1 > 0).map(|e| (e.0, e.1)).collect() }
}

/// Blocking: detect over the speech windows and decide. Error is a user-presentable string.
pub fn detect_route(windows: &[Vec<f32>], model_path: &Path, allowed_indic: &[&str]) -> Result<Decision, String> {
    let det = LangDetector::new(model_path).map_err(|e| e.to_string())?;
    let probs = det.detect_windows(windows).map_err(|e| e.to_string())?;
    let d = route_windows(&probs, allowed_indic);
    log::info!("Language detection: {:?} from {} windows (Indian-language wins: {:?})", d.route, d.windows, d.wins);
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(pairs: &[(&str, f32)]) -> Vec<(String, f32)> {
        pairs.iter().map(|(c, p)| (c.to_string(), *p)).collect()
    }

    #[test]
    fn clear_english() {
        let d = route_windows(&[w(&[("en", 0.9), ("hi", 0.05)]), w(&[("en", 0.8), ("ml", 0.1)])], &["hi", "ml"]);
        assert_eq!(d.route, Route::English);
    }

    #[test]
    fn clear_indic() {
        let d = route_windows(&[w(&[("ml", 0.8), ("en", 0.1)]), w(&[("ml", 0.9), ("en", 0.05)])], &["hi", "ml"]);
        assert_eq!(d.route, Route::Indic("ml".into()));
        assert_eq!(d.wins, vec![("ml".to_string(), 2)]);
    }

    #[test]
    fn code_mixed_meeting_routes_when_a_quarter_of_windows_are_indian() {
        // Tanglish: English wins 6 of 8 windows, Tamil wins 2 (25%).
        let mut ws: Vec<Vec<(String, f32)>> = (0..6).map(|_| w(&[("en", 0.7), ("ta", 0.2)])).collect();
        ws.push(w(&[("ta", 0.6), ("en", 0.3)]));
        ws.push(w(&[("ta", 0.5), ("en", 0.4)]));
        assert_eq!(route_windows(&ws, &["ta"]).route, Route::Indic("ta".into()));
    }

    #[test]
    fn a_lone_indian_window_is_not_enough() {
        let mut ws: Vec<Vec<(String, f32)>> = (0..7).map(|_| w(&[("en", 0.8), ("ta", 0.1)])).collect();
        ws.push(w(&[("ta", 0.9), ("en", 0.05)]));
        assert_eq!(route_windows(&ws, &["ta"]).route, Route::English); // 1 of 8 = 12.5%
    }

    #[test]
    fn disallowed_languages_are_ignored() {
        let d = route_windows(&[w(&[("en", 0.3), ("hi", 0.6)])], &["ta"]);
        assert_eq!(d.route, Route::English);
    }

    #[test]
    fn the_language_that_wins_most_windows_is_chosen() {
        let ws = vec![
            w(&[("en", 0.1), ("ta", 0.5), ("hi", 0.3)]),
            w(&[("en", 0.1), ("ta", 0.1), ("hi", 0.7)]),
            w(&[("hi", 0.6), ("ta", 0.2)]),
        ];
        assert_eq!(route_windows(&ws, &["ta", "hi"]).route, Route::Indic("hi".into()));
    }

    #[test]
    fn empty_or_no_allowed_languages_is_english() {
        assert_eq!(route_windows(&[], &["ta"]).route, Route::English);
        assert_eq!(route_windows(&[w(&[("ta", 0.9)])], &[]).route, Route::English);
    }

    #[test]
    fn window_layout_covers_the_whole_recording() {
        assert_eq!(window_layout(10 * SAMPLE_RATE), vec![(0, 10 * SAMPLE_RATE)]);
        let two = window_layout(50 * SAMPLE_RATE);
        assert_eq!(two.len(), 2);
        let long = window_layout(3600 * SAMPLE_RATE);
        assert_eq!(long.len(), MAX_WINDOWS);
        assert_eq!(long[0].0, 0);
        let last = long.last().unwrap();
        assert_eq!(last.0 + last.1, 3600 * SAMPLE_RATE);
        assert!(long.windows(2).all(|p| p[1].0 > p[0].0));
    }

    #[test]
    fn speech_windows_skip_across_pieces() {
        // Three speech pieces of 20 s each (60 s of speech): two windows of 30 s.
        let a = vec![1.0f32; 20 * SAMPLE_RATE];
        let b = vec![2.0f32; 20 * SAMPLE_RATE];
        let c = vec![3.0f32; 20 * SAMPLE_RATE];
        let ws = speech_windows(&[&a, &b, &c]);
        assert_eq!(ws.len(), 2);
        assert!(ws.iter().all(|w| w.len() == WINDOW));
        assert_eq!(ws[0][0], 1.0);
        assert_eq!(ws[0][WINDOW - 1], 2.0);
        assert_eq!(ws[1][0], 2.0);
        assert_eq!(ws[1][WINDOW - 1], 3.0);
    }
}
