#![forbid(unsafe_code)]

pub mod adapters;
pub mod audio;
pub mod config;
pub mod diag;
pub mod engine;
pub mod feedback;
pub mod runtime;
pub mod secrets;
pub mod speech_gate;
pub mod stt;
pub mod test_clip;

pub use engine::{COMPONENT_NAME, ENGINE_NAME, VoiceEngine, VoiceEngineFactory};
