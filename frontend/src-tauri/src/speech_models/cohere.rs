//! Cohere Transcribe 2.0 nano (8-bit ONNX) for English.
//!
//! Per <=30 s window: nemo128 features -> encoder (also returns the cross-attention
//! keys/values) -> greedy decoding with the merged decoder and its self-attention cache.

use super::fetch::PinnedFile;
use anyhow::{anyhow, Result};
use ndarray::{Array2, Array4};
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Transcript-settings provider id and model name.
pub const PROVIDER: &str = "cohere";
pub const MODEL_NAME: &str = "cohere-transcribe-2.0-nano-int8";
pub const ENCODER_FILE: &str = "encoder_model_int8.onnx";
pub const DECODER_FILE: &str = "decoder_model_merged_int8.onnx";
const TOKENIZER_FILE: &str = "tokenizer.json";

/// Masterx/cohere-transcribe-2.0-nano-ONNX @ 631c0c4e (Apache-2.0). The `.onnx_data` files
/// are the external weights and must sit next to their graphs under these exact names.
pub const FILES: &[PinnedFile] = &[
    PinnedFile {
        name: ENCODER_FILE,
        url: "https://huggingface.co/Masterx/cohere-transcribe-2.0-nano-ONNX/resolve/631c0c4e359270fa367d66941638e028265efdc4/onnx/encoder_model_int8.onnx",
        size: 1_653_432,
        sha256: "b9759b08bc4b4a1d330802d99f7447ba1d993cefa83fbbfc3d901f53c789b965",
    },
    PinnedFile {
        name: "encoder_model_int8.onnx_data",
        url: "https://huggingface.co/Masterx/cohere-transcribe-2.0-nano-ONNX/resolve/631c0c4e359270fa367d66941638e028265efdc4/onnx/encoder_model_int8.onnx_data",
        size: 496_539_648,
        sha256: "058aae3ee693e8ad2bcf0bd30bc1cb2310c47517ca9377229ce1675641b3657f",
    },
    PinnedFile {
        name: DECODER_FILE,
        url: "https://huggingface.co/Masterx/cohere-transcribe-2.0-nano-ONNX/resolve/631c0c4e359270fa367d66941638e028265efdc4/onnx/decoder_model_merged_int8.onnx",
        size: 564_381,
        sha256: "82203c04bc1327ca01727366b31bf9ce1c1db339039382538de178009950d42a",
    },
    PinnedFile {
        name: "decoder_model_merged_int8.onnx_data",
        url: "https://huggingface.co/Masterx/cohere-transcribe-2.0-nano-ONNX/resolve/631c0c4e359270fa367d66941638e028265efdc4/onnx/decoder_model_merged_int8.onnx_data",
        size: 142_659_584,
        sha256: "55036fc206fad17e8b4b9f40072d384c148610f4b4e80a40bc3ebaeb9add1b2e",
    },
    PinnedFile {
        name: TOKENIZER_FILE,
        url: "https://huggingface.co/Masterx/cohere-transcribe-2.0-nano-ONNX/resolve/631c0c4e359270fa367d66941638e028265efdc4/tokenizer.json",
        size: 1_816_684,
        sha256: "e1d0e811976d86979b8d4320d26b52c626b45588b1d9bb39846613bdb054fee5",
    },
    super::PREPROCESSOR,
];

/// Graphs that get the 8-bit fix after download.
pub const PATCH: &[&str] = &[ENCODER_FILE, DECODER_FILE];

const PROMPT: &[&str] = &[
    "\u{2581}",
    "<|startofcontext|>",
    "<|startoftranscript|>",
    "<|pnc|>",
    "<|verbatim|>",
    "<|en|>",
];
const EOS: usize = 3;
const MAX_TOKENS: usize = 384;

/// `<app_data>/models/cohere-transcribe-nano`
pub fn model_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("models").join("cohere-transcribe-nano")
}

pub fn status(dir: &Path) -> super::fetch::ModelStatus {
    super::fetch::status(dir, FILES)
}

struct Tokenizer {
    pieces: Vec<String>,
    special: Vec<bool>,
}

impl Tokenizer {
    fn load(path: &Path) -> Result<(Self, Vec<i64>)> {
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        let vocab = json["model"]["vocab"]
            .as_object()
            .ok_or_else(|| anyhow!("tokenizer.json: model.vocab is not a map"))?;
        let mut by_name = std::collections::HashMap::new();
        let mut size = 0usize;
        for (piece, id) in vocab {
            let id = id.as_u64().ok_or_else(|| anyhow!("tokenizer.json: bad id"))? as usize;
            by_name.insert(piece.clone(), id);
            size = size.max(id + 1);
        }
        let added: Vec<(String, usize, bool)> = json["added_tokens"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        Some((
                            t["content"].as_str()?.to_string(),
                            t["id"].as_u64()? as usize,
                            t["special"].as_bool().unwrap_or(false),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (c, id, _) in &added {
            by_name.insert(c.clone(), *id);
            size = size.max(id + 1);
        }
        let mut pieces = vec![String::new(); size];
        let mut special = vec![false; size];
        for (p, &id) in &by_name {
            pieces[id] = p.clone();
            if p.starts_with("<|") && p.ends_with("|>") {
                special[id] = true;
            }
        }
        for (_, id, s) in &added {
            special[*id] |= *s;
        }
        let prompt = PROMPT
            .iter()
            .map(|p| {
                by_name
                    .get(*p)
                    .map(|&i| i as i64)
                    .ok_or_else(|| anyhow!("tokenizer.json has no {p} token"))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((Self { pieces, special }, prompt))
    }

    fn decode(&self, ids: &[usize]) -> String {
        let mut bytes = Vec::new();
        for &id in ids {
            let Some(p) = self.pieces.get(id) else { continue };
            if self.special.get(id).copied().unwrap_or(false) {
                continue;
            }
            if p.len() == 6 && p.starts_with("<0x") && p.ends_with('>') {
                if let Ok(b) = u8::from_str_radix(&p[3..5], 16) {
                    bytes.push(b);
                    continue;
                }
            }
            bytes.extend_from_slice(p.replace('\u{2581}', " ").as_bytes());
        }
        String::from_utf8_lossy(&bytes)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub struct CohereEngine {
    pre: super::features::Preprocessor,
    encoder: Mutex<Session>,
    decoder: Mutex<Session>,
    cross_names: Vec<String>,
    past_names: Vec<String>,
    tokenizer: Tokenizer,
    prompt: Vec<i64>,
}

impl CohereEngine {
    pub fn load(dir: &Path) -> Result<Self> {
        super::fetch::ensure_patched(dir, PATCH)?;
        let pre = super::features::Preprocessor::load(&dir.join(super::PREPROCESSOR.name))?;
        let encoder = super::build_session(&dir.join(ENCODER_FILE))?;
        let decoder = super::build_session(&dir.join(DECODER_FILE))?;
        let cross_names: Vec<String> = encoder
            .outputs
            .iter()
            .map(|o| o.name.clone())
            .filter(|n| n.starts_with("cross_attn."))
            .collect();
        let past_names: Vec<String> = decoder
            .inputs
            .iter()
            .map(|i| i.name.clone())
            .filter(|n| n.starts_with("past_key_values."))
            .collect();
        if cross_names.is_empty() || past_names.is_empty() {
            return Err(anyhow!("Unexpected Cohere model signature"));
        }
        let (tokenizer, prompt) = Tokenizer::load(&dir.join(TOKENIZER_FILE))?;
        Ok(Self {
            pre,
            encoder: Mutex::new(encoder),
            decoder: Mutex::new(decoder),
            cross_names,
            past_names,
            tokenizer,
            prompt,
        })
    }

    /// Transcribe 16 kHz mono f32 audio of any length (30 s windows, joined with spaces).
    pub fn transcribe(&self, samples: &[f32]) -> Result<String> {
        let mut parts = Vec::new();
        for (a, b) in super::chunks::plan_chunks(samples) {
            if b - a < super::chunks::MIN_SAMPLES {
                continue;
            }
            let text = self.transcribe_chunk(&samples[a..b])?;
            if !text.is_empty() {
                parts.push(text);
            }
        }
        Ok(parts.join(" "))
    }

    fn transcribe_chunk(&self, pcm: &[f32]) -> Result<String> {
        let (feats, t) = self.pre.run(pcm)?;
        if t == 0 {
            return Ok(String::new());
        }
        // [1, 128, T] -> [1, T, 128]
        let feats = feats.permuted_axes([0, 2, 1]).as_standard_layout().to_owned();

        let (cross, s_enc): (Vec<(String, DynValue)>, usize) = {
            let mut enc = self.encoder.lock().map_err(|_| anyhow!("encoder lock poisoned"))?;
            let mut out = enc.run(vec![
                ("input_features", SessionInputValue::from(Tensor::from_array(feats)?)),
                ("input_lengths", SessionInputValue::from(Tensor::from_array(([1usize], vec![t as i64]))?)),
            ])?;
            let s_enc = out
                .get("last_hidden_state")
                .ok_or_else(|| anyhow!("encoder: no last_hidden_state"))?
                .try_extract_tensor::<f32>()?
                .0[1] as usize;
            let mut cross = Vec::with_capacity(self.cross_names.len());
            for n in &self.cross_names {
                let v = out.remove(n).ok_or_else(|| anyhow!("encoder: missing {n}"))?;
                cross.push((n.clone(), v));
            }
            (cross, s_enc)
        };

        let mut valid = t;
        for _ in 0..3 {
            valid = (valid.saturating_sub(1)) / 2 + 1;
        }
        let mut bias = Array4::<f32>::zeros((1, 1, 1, s_enc));
        for j in valid.min(s_enc)..s_enc {
            bias[[0, 0, 0, j]] = -1e4;
        }
        let bias = Tensor::from_array(bias)?;

        let mut dec = self.decoder.lock().map_err(|_| anyhow!("decoder lock poisoned"))?;
        let mut past: Vec<(String, DynValue)> = Vec::with_capacity(self.past_names.len());
        for n in &self.past_names {
            past.push((n.clone(), Tensor::<f32>::new(&ort::memory::Allocator::default(), [1usize, 4, 0, 128])?.into_dyn()));
        }
        let mut feed: Vec<i64> = self.prompt.clone();
        let mut pos = 0i64;
        let mut generated: Vec<usize> = Vec::new();

        for _ in 0..MAX_TOKENS {
            let len = feed.len();
            let ids = Array2::from_shape_vec((1, len), feed.clone())?;
            let positions = Array2::from_shape_vec((1, len), (pos..pos + len as i64).collect())?;
            let mut inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = vec![
                (Cow::Borrowed("input_ids"), Tensor::from_array(ids)?.into()),
                (Cow::Borrowed("position_ids"), Tensor::from_array(positions)?.into()),
                (Cow::Borrowed("cross_bias"), (&bias).into()),
            ];
            for (n, v) in &cross {
                inputs.push((Cow::Borrowed(n.as_str()), v.into()));
            }
            for (n, v) in past.drain(..) {
                inputs.push((Cow::Owned(n), v.into()));
            }
            let mut out = dec.run(inputs)?;
            pos += len as i64;

            let next = {
                let (shape, logits) = out
                    .get("logits")
                    .ok_or_else(|| anyhow!("decoder: no logits"))?
                    .try_extract_tensor::<f32>()?;
                let vocab = *shape.last().unwrap_or(&0) as usize;
                if vocab == 0 || logits.len() < vocab {
                    return Err(anyhow!("decoder: bad logits shape {:?}", shape));
                }
                argmax(&logits[logits.len() - vocab..])
            };
            for n in &self.past_names {
                let present = n.replacen("past_key_values.", "present.", 1);
                let v = out.remove(&present).ok_or_else(|| anyhow!("decoder: missing {present}"))?;
                past.push((n.clone(), v));
            }
            if next == EOS || repeating(&generated, next) {
                break;
            }
            generated.push(next);
            feed = vec![next as i64];
        }
        Ok(self.tokenizer.decode(&generated))
    }
}

fn argmax(row: &[f32]) -> usize {
    let mut best = 0;
    let mut best_v = f32::NEG_INFINITY;
    for (i, &v) in row.iter().enumerate() {
        if v > best_v {
            best_v = v;
            best = i;
        }
    }
    best
}

/// Stop on a stuck loop: the same token 16 times in a row.
fn repeating(generated: &[usize], next: usize) -> bool {
    generated.len() >= 15 && generated[generated.len() - 15..].iter().all(|&g| g == next)
}

// ── One shared engine, loaded on first use ────────────────────────────────────

static ENGINE: Mutex<Option<Arc<CohereEngine>>> = Mutex::new(None);

pub fn installed(app_data_dir: &Path) -> bool {
    status(&model_dir(app_data_dir)).installed
}

/// The loaded engine, loading it from `<app_data>/models/cohere-transcribe-nano` if needed.
/// Blocking (seconds on first call): run off the async runtime.
pub fn get_or_load(app_data_dir: &Path) -> Result<Arc<CohereEngine>> {
    if let Some(e) = ENGINE.lock().map_err(|_| anyhow!("engine lock poisoned"))?.as_ref() {
        return Ok(e.clone());
    }
    let dir = model_dir(app_data_dir);
    if !status(&dir).installed {
        return Err(anyhow!("The English speech model is not downloaded yet."));
    }
    let engine = Arc::new(CohereEngine::load(&dir)?);
    let mut g = ENGINE.lock().map_err(|_| anyhow!("engine lock poisoned"))?;
    Ok(g.get_or_insert(engine).clone())
}

/// Async wrappers for callers on the Tokio runtime.
pub async fn engine_for<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<Arc<CohereEngine>> {
    use tauri::Manager;
    let data = app.path().app_data_dir().map_err(|e| anyhow!("App data folder is not available: {e}"))?;
    tokio::task::spawn_blocking(move || get_or_load(&data))
        .await
        .map_err(|e| anyhow!("Cohere load task failed: {e}"))?
}

pub async fn transcribe_async(engine: Arc<CohereEngine>, samples: Vec<f32>) -> Result<String> {
    tokio::task::spawn_blocking(move || engine.transcribe(&samples))
        .await
        .map_err(|e| anyhow!("Cohere task failed: {e}"))?
}

pub fn loaded() -> Option<Arc<CohereEngine>> {
    ENGINE.lock().ok().and_then(|g| g.clone())
}

pub fn unload() {
    if let Ok(mut g) = ENGINE.lock() {
        *g = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_pinned() {
        for f in FILES {
            let rev = f.url.split("/resolve/").nth(1).unwrap().split('/').next().unwrap();
            assert_eq!(rev.len(), 40, "{} not pinned", f.name);
            assert_eq!(f.sha256.len(), 64);
        }
    }

    #[test]
    fn repeat_guard() {
        assert!(!repeating(&[5; 14], 5));
        assert!(repeating(&[5; 15], 5));
        assert!(!repeating(&[5; 15], 6));
    }

    /// Needs the real model: set COHERE_MODEL_DIR and COHERE_TEST_WAV (16 kHz mono).
    #[test]
    #[ignore]
    fn transcribes_english_clip() {
        let dir = PathBuf::from(std::env::var("COHERE_MODEL_DIR").unwrap());
        let wav = std::env::var("COHERE_TEST_WAV").unwrap();
        let pcm = crate::audio::decoder::decode_audio_file(Path::new(&wav)).unwrap().to_whisper_format();
        let e = CohereEngine::load(&dir).unwrap();
        let t0 = std::time::Instant::now();
        let text = e.transcribe(&pcm).unwrap();
        println!("{:?} in {:?}", text, t0.elapsed());
        assert!(!text.trim().is_empty());
    }
}
