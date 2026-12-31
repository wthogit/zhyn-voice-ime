use std::process::{Command, Stdio};

use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;

use crate::audio::SAMPLE_RATE;
use crate::diag::log_error;

pub fn notify_error(enabled: bool, message: &str) {
    log_error(format!("error: {message}"));
    if enabled {
        notify("Zhyn Voice error", message);
    }
}

fn notify(title: &str, body: &str) {
    let mut command = Command::new("notify-send");
    command
        .arg("--app-name=zhyn-voice-ime")
        .arg("--urgency=normal")
        .arg("--expire-time=5000")
        .arg(title)
        .arg(body)
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Reap the short-lived helper so notifications cannot accumulate zombies
    // in the long-running engine process.
    std::thread::spawn(move || {
        if let Err(error) = command.status() {
            log_error(format!("notify-send failed: {error}"));
        }
    });
}

pub fn cue_start(enabled: bool) {
    if enabled {
        play_tone(880.0, 70, 0.08);
    }
}

pub fn cue_stop(enabled: bool) {
    if enabled {
        play_tone(660.0, 70, 0.06);
    }
}

fn play_tone(frequency_hz: f32, duration_ms: u64, amplitude: f32) {
    std::thread::spawn(move || {
        let spec = Spec {
            format: Format::S16le,
            rate: SAMPLE_RATE,
            channels: 1,
        };
        let Ok(simple) = Simple::new(
            None,
            "zhyn-voice-ime",
            Direction::Playback,
            None,
            "Voice cue",
            &spec,
            None,
            None,
        ) else {
            return;
        };

        let samples = (u64::from(SAMPLE_RATE) * duration_ms / 1000) as usize;
        let fade = (samples / 5).max(1);
        let mut buffer = Vec::with_capacity(samples * 2);
        for index in 0..samples {
            let envelope = (index.min(fade) as f32 / fade as f32)
                .min((samples - index) as f32 / fade as f32)
                .clamp(0.0, 1.0);
            let phase = std::f32::consts::TAU * frequency_hz * index as f32 / SAMPLE_RATE as f32;
            let sample = (phase.sin() * amplitude * envelope * 32767.0) as i16;
            buffer.extend_from_slice(&sample.to_le_bytes());
        }
        let _ = simple.write(&buffer);
        let _ = simple.drain();
    });
}
