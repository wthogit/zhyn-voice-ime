use std::io::Cursor;

use hound::{SampleFormat, WavReader};
use thiserror::Error;

use crate::audio::AudioClip;

/// Compact English speech clip used by `profile test`.
///
/// Generated locally with the Speech Dispatcher `espeak-ng` English voice,
/// captured through PipeWire, and trimmed to the fixed short test utterance.
/// The dedicated phrase makes connection-test transcripts easy to recognize
/// and avoids coupling the test to external audio samples. Embedding it avoids
/// a runtime data-file dependency and keeps profile tests deterministic.
pub const TEST_CLIP_BYTES: &[u8] = include_bytes!("../data/test-audio.wav");
pub const TEST_CLIP_TEXT: &str = "This is a test message 12345.";
pub const TEST_CLIP_DESCRIPTION: &str =
    "built-in English test utterance: This is a test message 12345.";

#[derive(Debug, Error)]
pub enum TestClipError {
    #[error("built-in test clip is invalid: {0}")]
    Wav(#[from] hound::Error),
    #[error("built-in test clip has an unexpected format: {0}")]
    Format(String),
}

pub fn load_test_clip() -> Result<AudioClip, TestClipError> {
    let mut reader = WavReader::new(Cursor::new(TEST_CLIP_BYTES))?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.sample_rate != crate::audio::SAMPLE_RATE
        || spec.bits_per_sample != 16
        || spec.sample_format != SampleFormat::Int
    {
        return Err(TestClipError::Format(format!(
            "{} Hz, {} channel(s), {}-bit {:?}",
            spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
        )));
    }
    let samples = reader.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    if samples.is_empty() {
        return Err(TestClipError::Format("no samples".to_string()));
    }
    Ok(AudioClip {
        samples,
        sample_rate: spec.sample_rate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_test_clip_is_decodable_speech_duration_audio() {
        let clip = load_test_clip().expect("test clip");
        assert!(TEST_CLIP_DESCRIPTION.contains(TEST_CLIP_TEXT));
        assert_eq!(clip.sample_rate, crate::audio::SAMPLE_RATE);
        assert!(clip.duration().as_millis() >= 3000);
        assert!(clip.duration().as_millis() <= 5000);
        assert!(clip.samples.iter().any(|sample| *sample != 0));
    }
}
