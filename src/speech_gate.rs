use thiserror::Error;

use crate::audio::AudioClip;

const FRAME_MS: u64 = 20;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GateError {
    #[error("no speech detected")]
    NoSpeech,
    #[error("speech is too short ({actual_ms} ms; minimum is {minimum_ms} ms)")]
    TooShort { actual_ms: u64, minimum_ms: u64 },
}

#[derive(Debug, Clone, Copy)]
pub struct SpeechGate {
    threshold_db: f32,
    min_speech_ms: u64,
}

impl SpeechGate {
    pub fn new(threshold_db: f32, min_speech_ms: u64) -> Self {
        Self {
            threshold_db,
            min_speech_ms,
        }
    }

    /// Trim leading/trailing low-energy frames and reject clips with too
    /// little speech. This is the deliberately simple Phase 1 gate; a real
    /// VAD could replace it behind the same interface.
    pub fn gate(&self, clip: &AudioClip) -> Result<AudioClip, GateError> {
        if clip.samples.is_empty() || clip.sample_rate == 0 {
            return Err(GateError::NoSpeech);
        }

        let frame_samples = ((u64::from(clip.sample_rate) * FRAME_MS) / 1000).max(1) as usize;
        let mut frames = Vec::new();
        let mut speech_samples = 0_usize;

        for (index, frame) in clip.samples.chunks(frame_samples).enumerate() {
            let is_speech = frame_db(frame) >= self.threshold_db;
            if is_speech {
                speech_samples += frame.len();
            }
            frames.push((index, is_speech));
        }

        let first = frames
            .iter()
            .find_map(|(index, speech)| speech.then_some(*index));
        let last = frames
            .iter()
            .rev()
            .find_map(|(index, speech)| speech.then_some(*index));
        let (Some(first), Some(last)) = (first, last) else {
            return Err(GateError::NoSpeech);
        };

        let actual_ms = (speech_samples as u64 * 1000) / u64::from(clip.sample_rate);
        if actual_ms < self.min_speech_ms {
            return Err(GateError::TooShort {
                actual_ms,
                minimum_ms: self.min_speech_ms,
            });
        }

        let start = first * frame_samples;
        let end = ((last + 1) * frame_samples).min(clip.samples.len());
        Ok(AudioClip {
            samples: clip.samples[start..end].to_vec(),
            sample_rate: clip.sample_rate,
        })
    }
}

fn frame_db(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return f32::NEG_INFINITY;
    }
    let sum_squares = frame
        .iter()
        .map(|sample| (f64::from(*sample) / 32768.0).powi(2))
        .sum::<f64>();
    let rms = (sum_squares / frame.len() as f64).sqrt();
    if rms <= 0.0 {
        f32::NEG_INFINITY
    } else {
        (20.0 * rms.log10()) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::SAMPLE_RATE;
    use std::f32::consts::TAU;

    fn sine(freq_hz: f32, ms: u64, amplitude: f32) -> Vec<i16> {
        let samples = (u64::from(SAMPLE_RATE) * ms / 1000) as usize;
        (0..samples)
            .map(|index| {
                let phase = TAU * freq_hz * index as f32 / SAMPLE_RATE as f32;
                (phase.sin() * amplitude * 32767.0) as i16
            })
            .collect()
    }

    #[test]
    fn silence_is_rejected() {
        let gate = SpeechGate::new(-50.0, 300);
        let clip = AudioClip::new(vec![0; SAMPLE_RATE as usize]);
        assert_eq!(gate.gate(&clip), Err(GateError::NoSpeech));
    }

    #[test]
    fn short_speech_is_rejected() {
        let gate = SpeechGate::new(-50.0, 300);
        let clip = AudioClip::new(sine(440.0, 100, 0.4));
        assert_eq!(
            gate.gate(&clip),
            Err(GateError::TooShort {
                actual_ms: 100,
                minimum_ms: 300
            })
        );
    }

    #[test]
    fn leading_and_trailing_silence_is_trimmed() {
        let gate = SpeechGate::new(-50.0, 300);
        let mut samples = vec![0; SAMPLE_RATE as usize / 2];
        samples.extend(sine(440.0, 600, 0.4));
        samples.extend(vec![0; SAMPLE_RATE as usize / 4]);
        let clip = AudioClip::new(samples);

        let gated = gate.gate(&clip).unwrap();
        assert_eq!(gated.sample_rate, SAMPLE_RATE);
        assert!(gated.samples.len() >= SAMPLE_RATE as usize * 600 / 1000);
        assert!(gated.samples.len() <= SAMPLE_RATE as usize * 620 / 1000);
    }
}
