// audio/transcription/cohere_provider.rs
//
// Cohere Transcribe 2.0 nano (English) as a live transcription provider. Indian-language
// meetings are re-transcribed after the call by the language router.

use super::provider::{TranscriptionError, TranscriptionProvider, TranscriptResult};
use crate::speech_models::cohere::{self, CohereEngine};
use async_trait::async_trait;
use std::sync::Arc;

pub struct CohereProvider {
    engine: Arc<CohereEngine>,
}

impl CohereProvider {
    pub fn new(engine: Arc<CohereEngine>) -> Self {
        Self { engine }
    }
}

#[async_trait]
impl TranscriptionProvider for CohereProvider {
    async fn transcribe(
        &self,
        audio: Vec<f32>,
        _language: Option<String>,
    ) -> std::result::Result<TranscriptResult, TranscriptionError> {
        match cohere::transcribe_async(self.engine.clone(), audio).await {
            Ok(text) => Ok(TranscriptResult { text, confidence: None, is_partial: false }),
            Err(e) => Err(TranscriptionError::EngineFailed(e.to_string())),
        }
    }

    async fn is_model_loaded(&self) -> bool {
        true
    }

    async fn get_current_model(&self) -> Option<String> {
        Some(cohere::MODEL_NAME.to_string())
    }

    fn provider_name(&self) -> &'static str {
        "Cohere"
    }
}
