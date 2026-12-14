//! Splitting long audio into model-sized windows at quiet points.

pub const SAMPLE_RATE: usize = 16_000;
/// Maximum audio per model call.
pub const MAX_CHUNK: usize = 30 * SAMPLE_RATE;
/// A split point is searched for in the last part of a window.
const SPLIT_SEARCH: usize = 5 * SAMPLE_RATE;
/// Anything shorter than this is not worth running (25 ms = one STFT window).
pub const MIN_SAMPLES: usize = 400;

/// Windows of at most 30 s, cut at the quietest 50 ms frame within the last 5 s.
pub fn plan_chunks(samples: &[f32]) -> Vec<(usize, usize)> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let n = samples.len();
    while start < n {
        let hard_end = (start + MAX_CHUNK).min(n);
        if hard_end == n {
            chunks.push((start, n));
            break;
        }
        let end = quietest_point(samples, hard_end.saturating_sub(SPLIT_SEARCH).max(start + 1), hard_end);
        chunks.push((start, end));
        start = end;
    }
    chunks
}

fn quietest_point(samples: &[f32], from: usize, to: usize) -> usize {
    const FRAME: usize = SAMPLE_RATE / 20;
    if to <= from + FRAME {
        return to;
    }
    let mut best_pos = to;
    let mut best_energy = f32::MAX;
    let mut pos = from;
    while pos + FRAME <= to {
        let e: f32 = samples[pos..pos + FRAME].iter().map(|s| s * s).sum();
        if e < best_energy {
            best_energy = e;
            best_pos = pos + FRAME / 2;
        }
        pos += FRAME / 2;
    }
    best_pos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cover_audio_and_respect_limit() {
        let n = 95 * SAMPLE_RATE + 123;
        let mut audio = vec![0.3f32; n];
        for s in audio[27 * SAMPLE_RATE..27 * SAMPLE_RATE + 4000].iter_mut() {
            *s = 0.0;
        }
        let chunks = plan_chunks(&audio);
        assert_eq!(chunks.first().unwrap().0, 0);
        assert_eq!(chunks.last().unwrap().1, n);
        for w in chunks.windows(2) {
            assert_eq!(w[0].1, w[1].0);
        }
        for (a, b) in &chunks {
            assert!(b - a <= MAX_CHUNK && b > a);
        }
        let first_end = chunks[0].1;
        assert!(first_end >= 27 * SAMPLE_RATE && first_end <= 27 * SAMPLE_RATE + 4000);
    }

    #[test]
    fn short_audio_is_single_chunk() {
        assert_eq!(plan_chunks(&vec![0.0; 1000]), vec![(0, 1000)]);
        assert!(plan_chunks(&[]).is_empty());
    }
}

