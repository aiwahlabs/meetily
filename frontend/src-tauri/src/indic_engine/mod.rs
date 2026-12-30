//! Spoken-language identification (Whisper base) that decides whether a recording goes to
//! Cohere (English and other languages) or to Sarvam (Indian languages). The old on-device
//! IndicConformer engine was removed; Indian-language transcription is `speech_models::sarvam`.

pub mod lid;

pub use lid::SUPPORTED;
