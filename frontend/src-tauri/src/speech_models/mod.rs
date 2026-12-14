//! Speech models: Cohere Transcribe 2.0 nano (8-bit, on this device) for English and other
//! non-Indian languages, and `sarvam` (cloud) for Indian-language meetings written in English.
//! Both run after the call; nothing transcribes during it.
//!
//! The model is a community 8-bit ONNX export downloaded from a pinned commit (`fetch`),
//! then fixed on this computer so it runs correctly on x86 (`u8patch`).

pub mod chunks;
pub mod cohere;
pub mod commands;
pub mod features;
pub mod fetch;
pub mod sarvam;
pub mod sarvam_usage;
pub mod u8patch;

use anyhow::{Context, Result};
use ort::execution_providers::CPUExecutionProvider;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use std::path::Path;

/// Shared NeMo 128-bin log-mel preprocessor .
pub const PREPROCESSOR: fetch::PinnedFile = fetch::PinnedFile {
    name: "nemo128.onnx",
    url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/nemo128.onnx",
    size: 139_764,
    sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
};

pub fn build_session(path: &Path) -> Result<Session> {
    crate::ensure_onnx_runtime_available()?;
    let session = Session::builder()?
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .with_execution_providers(vec![CPUExecutionProvider::default().build()])?
        .commit_from_file(path)
        .with_context(|| format!("Failed to load {}", path.display()))?;
    Ok(session)
}
