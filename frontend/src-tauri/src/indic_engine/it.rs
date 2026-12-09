//! Real-model integration tests. Ignored by default; run with
//! `INDIC_SCRATCH=<dir> cargo test --release -p meetily --lib -- indic_engine::it --ignored --nocapture --test-threads=1`
//! Layout of <dir>: `install/` (model files), `clips/` (*.f32 + refs.json), `whisper/ggml-*.bin`.

use super::*;
use std::path::PathBuf;
use std::time::Instant;

fn scratch() -> PathBuf {
    PathBuf::from(std::env::var("INDIC_SCRATCH").expect("set INDIC_SCRATCH"))
}

fn init_ort() {
    let dll = std::env::var("INDIC_ORT_DLL").expect("set INDIC_ORT_DLL");
    ort::init_from(dll).commit().expect("ort init");
}

fn rss_mb() -> f64 {
    use sysinfo::{Pid, System};
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid).map(|p| p.memory() as f64 / 1048576.0).unwrap_or(0.0)
}

fn read_f32(path: &std::path::Path) -> Vec<f32> {
    std::fs::read(path)
        .unwrap()
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

fn normalize(s: &str) -> Vec<char> {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c.is_whitespace() || is_mark(c) { c } else { ' ' })
        .collect();
    cleaned
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect()
}

fn is_mark(c: char) -> bool {
    // Indic vowel signs / viramas / nukta / chillu (combining marks) are not alphanumeric in Rust.
    matches!(c as u32, 0x0900..=0x0DFF) || c == '\u{200c}' || c == '\u{200d}'
}

fn cer(hyp: &str, reference: &str) -> f64 {
    let (h, r) = (normalize(hyp), normalize(reference));
    if r.is_empty() {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=h.len()).collect();
    for i in 1..=r.len() {
        let mut cur = vec![i; h.len() + 1];
        for j in 1..=h.len() {
            let sub = prev[j - 1] + (r[i - 1] != h[j - 1]) as usize;
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        prev = cur;
    }
    prev[h.len()] as f64 / r.len() as f64
}

#[tokio::test]
#[ignore]
async fn download_real_files() {
    let dir = scratch().join("install");
    let token = tokio_util::sync::CancellationToken::new();
    let t = Instant::now();
    let last = std::sync::atomic::AtomicU64::new(0);
    model::download(&dir, &token, |d, total| {
        let pct = d * 100 / total;
        if pct != last.swap(pct, std::sync::atomic::Ordering::Relaxed) && pct % 10 == 0 {
            println!("download {pct}% ({d}/{total})");
        }
    })
    .await
    .unwrap();
    println!("download took {:?}", t.elapsed());
    let s = model::status(&dir);
    println!("status: {:?}", s);
    assert!(s.installed);
    model::verify(&dir).unwrap();
}

#[test]
#[ignore]
fn transcribe_and_lid_real_clips() {
    init_ort();
    let root = scratch();
    let refs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("clips/refs.json")).unwrap()).unwrap();
    let rss0 = rss_mb();
    let t = Instant::now();
    let skip_asr = std::env::var("INDIC_SKIP_ASR").is_ok();
    let eng = if skip_asr { None } else { Some(IndicEngine::load(&root.join("install")).expect("load engine")) };
    println!("engine load: {:?}, RSS {:.0} MB -> {:.0} MB", t.elapsed(), rss0, rss_mb());

    let lid_model = root.join(std::env::var("INDIC_LID").unwrap_or("whisper/ggml-base.bin".into()));
    let t = Instant::now();
    let det = LangDetector::new(&lid_model).expect("lid load");
    println!("lid model load: {:?}", t.elapsed());
    let allowed: Vec<&str> = SUPPORTED.iter().map(|(c, _)| *c).collect();

    let mut names: Vec<String> = refs.as_object().unwrap().keys().cloned().collect();
    names.sort();
    for name in names {
        let samples = read_f32(&root.join(format!("clips/{name}.f32")));
        let secs = samples.len() as f64 / 16000.0;
        let code = name.split('_').next().unwrap();
        let reference = refs[&name].as_str().unwrap();

        if code != "en" && !skip_asr {
            let eng = eng.as_ref().unwrap();
            let t = Instant::now();
            let text = eng.transcribe(&samples, code).expect("transcribe");
            let el = t.elapsed().as_secs_f64();
            println!(
                "[{name}] {secs:.1}s RTF {:.3} CER {:.3} RSS {:.0} MB\n  hyp: {text}\n  ref: {reference}",
                el / secs,
                cer(&text, reference),
                rss_mb()
            );
        }
        let t = Instant::now();
        let probs = det.detect(&samples).expect("lid");
        let top: Vec<String> = probs.iter().take(3).map(|(c, p)| format!("{c}={p:.2}")).collect();
        let r = route(&[probs.clone()], &allowed);
        println!("[{name}] LID top3 {:?} route {:?} ({:.2}s)", top, r, t.elapsed().as_secs_f64());
    }

    if skip_asr { return; }
    let eng = eng.as_ref().unwrap();
    // Long-audio chunking: concatenate all non-English clips (~35 s+) and a 2x repeat.
    let mut long = Vec::new();
    for n in ["ml_in_0", "ml_in_1", "ml_in_0", "ml_in_1", "ml_in_0", "ml_in_1"] {
        long.extend(read_f32(&root.join(format!("clips/{n}.f32"))));
    }
    let secs = long.len() as f64 / 16000.0;
    let t = Instant::now();
    let text = eng.transcribe(&long, "ml").unwrap();
    println!("[long ml] {secs:.1}s RTF {:.3} RSS {:.0} MB chars {}", t.elapsed().as_secs_f64() / secs, rss_mb(), text.chars().count());
}

/// AIWAH: pick the Indian language with IndicConformer's own heads (vs Whisper base).
#[test]
#[ignore]
fn conformer_language_id_real_clips() {
    init_ort();
    let root = scratch();
    let refs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("clips/refs.json")).unwrap()).unwrap();
    let eng = IndicEngine::load(&root.join("install")).expect("load engine");
    let langs = ["ml", "ta", "hi", "te", "kn"];
    let mut names: Vec<String> = refs.as_object().unwrap().keys().cloned().collect();
    names.sort();
    let (mut ok, mut total) = (0, 0);
    for name in names {
        let code = name.split('_').next().unwrap();
        if !langs.contains(&code) {
            continue;
        }
        let samples = read_f32(&root.join(format!("clips/{name}.f32")));
        let t = Instant::now();
        let scores = eng.language_scores(&[&samples], &langs).unwrap();
        total += 1;
        if scores[0].0 == code {
            ok += 1;
        }
        let top: Vec<String> = scores.iter().map(|(c, s)| format!("{c}={s:.3}")).collect();
        println!("[{name}] conformer LID {:?} ({:.2}s){}", top, t.elapsed().as_secs_f64(),
                 if scores[0].0 == code { "" } else { "  WRONG" });
    }
    println!("conformer LID correct {ok}/{total}");
}

/// AIWAH: Whisper (e.g. large-v3-turbo) on the same clips: transcribe in the language,
/// Whisper's own translate-to-English, and language detection. `INDIC_WHISPER=whisper/<file>`.
#[test]
#[ignore]
fn whisper_on_indic_clips() {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    let root = scratch();
    let model = std::env::var("INDIC_WHISPER").unwrap_or("whisper/ggml-large-v3-turbo.bin".into());
    let beam: i32 = std::env::var("INDIC_BEAM").ok().and_then(|b| b.parse().ok()).unwrap_or(2);
    let threads = std::thread::available_parallelism().map(|n| n.get().min(8) as i32).unwrap_or(4);
    let t = Instant::now();
    let ctx = WhisperContext::new_with_params(
        &root.join(&model).to_string_lossy(),
        WhisperContextParameters { use_gpu: false, ..Default::default() },
    )
    .expect("load whisper");
    println!("load {model}: {:?} RSS {:.0} MB, beam {beam}, threads {threads}", t.elapsed(), rss_mb());
    let refs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("clips/refs.json")).unwrap()).unwrap();
    let run = |samples: &[f32], lang: &str, translate: bool| -> String {
        let mut p = FullParams::new(SamplingStrategy::BeamSearch { beam_size: beam, patience: 1.0 });
        p.set_n_threads(threads);
        p.set_language(Some(lang));
        p.set_translate(translate);
        p.set_no_timestamps(true);
        p.set_print_special(false);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_suppress_non_speech_tokens(true);
        p.set_temperature(0.0);
        p.set_no_speech_thold(0.55);
        let mut st = ctx.create_state().unwrap();
        st.full(p, samples).unwrap();
        let n = st.full_n_segments().unwrap();
        (0..n).filter_map(|i| st.full_get_segment_text_lossy(i).ok()).collect::<Vec<_>>().join(" ").trim().to_string()
    };
    let mut names: Vec<String> = refs.as_object().unwrap().keys().cloned().collect();
    names.sort_by_key(|n| (n.split('_').next().unwrap().to_string(), n.rsplit('_').next().unwrap().parse::<u32>().unwrap_or(0)));
    let only: Option<String> = std::env::var("INDIC_ONLY").ok();
    let mut out = serde_json::Map::new();
    let (mut audio_s, mut tr_s, mut tl_s, mut lid_ok, mut n) = (0f64, 0f64, 0f64, 0, 0);
    for name in names {
        if only.as_deref().map(|o| !name.starts_with(o)).unwrap_or(false) {
            continue;
        }
        let code = name.split('_').next().unwrap().to_string();
        let samples = read_f32(&root.join(format!("clips/{name}.f32")));
        let secs = samples.len() as f64 / 16000.0;
        // Language detection with this model's encoder (first 30 s).
        let mut st = ctx.create_state().unwrap();
        st.pcm_to_mel(&samples[..samples.len().min(30 * 16000)], threads as usize).unwrap();
        let (_, probs) = st.lang_detect(0, threads as usize).unwrap();
        let mut top: Vec<(String, f32)> = probs
            .iter()
            .enumerate()
            .filter_map(|(i, &p)| whisper_rs::get_lang_str(i as i32).map(|c| (c.to_string(), p)))
            .collect();
        top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let t = Instant::now();
        let text = run(&samples, &code, false);
        let a = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let english = if std::env::var("INDIC_NO_TRANSLATE").is_ok() { String::new() } else { run(&samples, &code, true) };
        let b = t.elapsed().as_secs_f64();
        let c = cer(&text, refs[&name].as_str().unwrap());
        lid_ok += (top[0].0 == code) as usize;
        n += 1;
        audio_s += secs;
        tr_s += a;
        tl_s += b;
        println!(
            "[{name}] {secs:.1}s CER {c:.3} RTF {:.2}/{:.2} LID {}={:.2}\n  asr: {text}\n  en:  {english}",
            a / secs, b / secs, top[0].0, top[0].1
        );
        out.insert(name.clone(), serde_json::json!({
            "text": text, "english": english, "cer": c, "secs": secs, "t_text": a, "t_english": b,
            "lid": top.iter().take(3).map(|(c, p)| serde_json::json!([c, p])).collect::<Vec<_>>(),
        }));
    }
    println!("TOTAL {n} clips {audio_s:.0}s audio, RTF transcribe {:.2} translate {:.2}, LID correct {lid_ok}/{n}, RSS {:.0} MB",
        tr_s / audio_s, tl_s / audio_s, rss_mb());
    let tag = std::path::Path::new(&model).file_stem().unwrap().to_string_lossy().to_string();
    std::fs::write(root.join(format!("{tag}_b{beam}.json")), serde_json::to_vec_pretty(&out).unwrap()).unwrap();
}
