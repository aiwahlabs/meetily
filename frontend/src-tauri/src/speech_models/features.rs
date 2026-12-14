//! 16 kHz mono f32 -> NeMo 128-bin log-mel features, via `nemo128.onnx`.

use anyhow::{anyhow, Result};
use ndarray::{Array1, Array2, Array3};
use ort::inputs;
use ort::session::Session;
use ort::value::TensorRef;
use std::path::Path;
use std::sync::Mutex;

pub struct Preprocessor(Mutex<Session>);

impl Preprocessor {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self(Mutex::new(super::build_session(path)?)))
    }

    /// Returns features `[1, 128, T]` cut to the valid frames, and T.
    pub fn run(&self, pcm: &[f32]) -> Result<(Array3<f32>, usize)> {
        let n = pcm.len();
        let wave = Array2::from_shape_vec((1, n), pcm.to_vec())?;
        let wave_len = Array1::from_vec(vec![n as i64]);
        let mut s = self.0.lock().map_err(|_| anyhow!("preprocessor lock poisoned"))?;
        let out = s.run(inputs![
            "waveforms" => TensorRef::from_array_view(wave.view())?,
            "waveforms_lens" => TensorRef::from_array_view(wave_len.view())?,
        ])?;
        let f = out
            .get("features")
            .ok_or_else(|| anyhow!("preprocessor: no 'features' output"))?
            .try_extract_array::<f32>()?;
        let valid = out
            .get("features_lens")
            .ok_or_else(|| anyhow!("preprocessor: no 'features_lens' output"))?
            .try_extract_array::<i64>()?
            .iter()
            .next()
            .copied()
            .unwrap_or(0)
            .max(0) as usize;
        let shape = f.shape();
        if shape.len() != 3 || shape[0] != 1 {
            return Err(anyhow!("Unexpected feature shape {:?}", shape));
        }
        let (bins, frames) = (shape[1], shape[2]);
        let t = valid.min(frames);
        let mut cut = Array3::<f32>::zeros((1, bins, t));
        cut.assign(&f.slice(ndarray::s![.., .., ..t]));
        Ok((cut, t))
    }
}
