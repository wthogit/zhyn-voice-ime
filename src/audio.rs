use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavSpec, WavWriter};
use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::standard::Mainloop;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_binding::time::MicroSeconds;
use libpulse_simple_binding::Simple;
use thiserror::Error;

use crate::diag::{log_debug, log_event};

pub const SAMPLE_RATE: u32 = 16_000;
const CHANNELS: u8 = 1;
const CHUNK_BYTES: usize = 640; // 20 ms of 16 kHz mono signed 16-bit audio
const FRAGMENT_BYTES: u32 = CHUNK_BYTES as u32;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("cannot connect to the audio server: {0}")]
    Connect(String),
    #[error("audio capture failed: {0}")]
    Read(String),
    #[error("audio capture thread failed: {0}")]
    Thread(String),
    #[error("audio capture startup timed out")]
    StartupTimeout,
    #[error("audio input device listing failed: {0}")]
    SourceList(String),
}

#[derive(Debug, Error)]
pub enum WavError {
    #[error("WAV encoding failed: {0}")]
    Hound(#[from] hound::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioClip {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSource {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

/// Return peak and RMS levels in dBFS for the given signed 16-bit samples.
pub fn levels_db(samples: &[i16]) -> (f32, f32) {
    if samples.is_empty() {
        return (f32::NEG_INFINITY, f32::NEG_INFINITY);
    }
    let mut peak = 0.0_f64;
    let mut sum_squares = 0.0_f64;
    for sample in samples {
        let value = f64::from(*sample) / 32768.0;
        peak = peak.max(value.abs());
        sum_squares += value * value;
    }
    let rms = (sum_squares / samples.len() as f64).sqrt();
    (db_from_amplitude(peak), db_from_amplitude(rms))
}

fn db_from_amplitude(amplitude: f64) -> f32 {
    if amplitude <= 0.0 {
        f32::NEG_INFINITY
    } else {
        (20.0 * amplitude.log10()) as f32
    }
}

impl AudioClip {
    pub fn new(samples: Vec<i16>) -> Self {
        Self {
            samples,
            sample_rate: SAMPLE_RATE,
        }
    }

    pub fn duration(&self) -> Duration {
        if self.sample_rate == 0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(self.samples.len() as f64 / f64::from(self.sample_rate))
    }

    pub fn to_wav(&self) -> Result<Vec<u8>, WavError> {
        let mut cursor = Cursor::new(Vec::new());
        let spec = WavSpec {
            channels: u16::from(CHANNELS),
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        {
            let mut writer = WavWriter::new(&mut cursor, spec)?;
            for sample in &self.samples {
                writer.write_sample(*sample)?;
            }
            writer.finalize()?;
        }
        Ok(cursor.into_inner())
    }
}

const SOURCE_LIST_TIMEOUT: Duration = Duration::from_secs(2);
const SOURCE_RESOLVE_TIMEOUT: Duration = Duration::from_millis(750);
const MAINLOOP_POLL_US: u64 = 100_000;

/// Enumerate non-monitor PulseAudio/PipeWire input sources.
///
/// Monitor sources mirror output sinks and are not useful as microphone
/// choices, so they are filtered out. The connection and introspection calls
/// are bounded so a missing or stalled audio server does not freeze callers.
pub fn list_audio_sources() -> Result<Vec<AudioSource>, AudioError> {
    list_audio_sources_with_timeout(SOURCE_LIST_TIMEOUT)
}

/// Return the effective source label for capture logging.
///
/// Explicit source names are resolved to the current device description when
/// possible; an empty configuration resolves the server's current default
/// input. The lookup is bounded so a stalled audio server cannot block capture
/// for long.
pub fn resolve_source_label(configured: Option<&str>) -> Result<String, AudioError> {
    let sources = list_audio_sources_with_timeout(SOURCE_RESOLVE_TIMEOUT)?;
    Ok(source_label_from_sources(configured, &sources))
}

fn list_audio_sources_with_timeout(timeout: Duration) -> Result<Vec<AudioSource>, AudioError> {
    let mut mainloop = Mainloop::new().ok_or_else(|| {
        AudioError::SourceList("could not allocate an audio mainloop".to_string())
    })?;
    let mut context = Context::new(&mainloop, "zhyn-voice-ime")
        .ok_or_else(|| AudioError::SourceList("could not create an audio context".to_string()))?;

    context
        .connect(None, FlagSet::NOAUTOSPAWN, None)
        .map_err(|error| AudioError::SourceList(format!("connect: {error}")))?;
    let deadline = Instant::now() + timeout;
    wait_for_connection(&mut mainloop, &context, deadline)?;

    let default_source = Arc::new(Mutex::new(None::<String>));
    let server_done = Arc::new(AtomicBool::new(false));
    let introspector = context.introspect();
    let _server_operation = introspector.get_server_info({
        let default_source = Arc::clone(&default_source);
        let server_done = Arc::clone(&server_done);
        move |info: &libpulse_binding::context::introspect::ServerInfo<'_>| {
            *default_source.lock().expect("default source lock") =
                info.default_source_name.as_deref().map(str::to_owned);
            // A missing default source is not an error; it can happen on a
            // server with no configured default input.
            server_done.store(true, Ordering::Relaxed);
        }
    });
    wait_for_done(&mut mainloop, &server_done, deadline)?;

    let raw_sources = Arc::new(Mutex::new(Vec::<AudioSource>::new()));
    let list_done = Arc::new(AtomicBool::new(false));
    let list_failed = Arc::new(AtomicBool::new(false));
    let _list_operation = introspector.get_source_info_list({
        let raw_sources = Arc::clone(&raw_sources);
        let list_done = Arc::clone(&list_done);
        let list_failed = Arc::clone(&list_failed);
        move |result: ListResult<&libpulse_binding::context::introspect::SourceInfo<'_>>| {
            match result {
                ListResult::Item(info) => {
                    if info.monitor_of_sink.is_some() {
                        return;
                    }
                    let Some(name) = info
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                    else {
                        return;
                    };
                    let description = info
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|description| !description.is_empty())
                        .map(str::to_owned)
                        .or_else(|| info.proplist.get_str("device.description"))
                        .filter(|description| !description.trim().is_empty())
                        .unwrap_or_else(|| name.to_owned());
                    raw_sources
                        .lock()
                        .expect("audio source lock")
                        .push(AudioSource {
                            name: name.to_owned(),
                            description,
                            is_default: false,
                        });
                }
                ListResult::End => list_done.store(true, Ordering::Relaxed),
                ListResult::Error => {
                    list_failed.store(true, Ordering::Relaxed);
                    list_done.store(true, Ordering::Relaxed);
                }
            }
        }
    });
    wait_for_operation(&mut mainloop, &list_done, &list_failed, deadline)?;

    let default_source = default_source.lock().expect("default source lock").clone();
    let mut sources = raw_sources.lock().expect("audio source lock").clone();
    for source in &mut sources {
        source.is_default = default_source.as_deref() == Some(source.name.as_str());
    }
    sources.sort_by(|left, right| {
        right
            .is_default
            .cmp(&left.is_default)
            .then_with(|| {
                left.description
                    .to_lowercase()
                    .cmp(&right.description.to_lowercase())
            })
            .then_with(|| left.name.cmp(&right.name))
    });
    context.disconnect();
    Ok(sources)
}

fn source_label_from_sources(configured: Option<&str>, sources: &[AudioSource]) -> String {
    let configured = configured
        .map(str::trim)
        .filter(|source| !source.is_empty());
    let selected = match configured {
        Some(name) => sources.iter().find(|source| source.name == name),
        None => sources.iter().find(|source| source.is_default),
    };
    match (selected, configured) {
        (Some(source), _) => describe_source(source),
        (None, Some(name)) => format!("{name} (not currently listed)"),
        (None, None) => "system default (no input reported)".to_string(),
    }
}

fn describe_source(source: &AudioSource) -> String {
    let description = source.description.trim();
    if description.is_empty() || description.eq_ignore_ascii_case(source.name.trim()) {
        source.name.clone()
    } else {
        format!("{description} ({})", source.name)
    }
}

fn wait_for_connection(
    mainloop: &mut Mainloop,
    context: &Context,
    deadline: Instant,
) -> Result<(), AudioError> {
    loop {
        match context.get_state() {
            State::Ready => return Ok(()),
            State::Failed | State::Terminated => {
                return Err(AudioError::SourceList(
                    "could not connect to the audio server".to_string(),
                ));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(AudioError::SourceList(
                "timed out connecting to the audio server".to_string(),
            ));
        }
        pump_mainloop(mainloop)?;
    }
}

fn wait_for_operation(
    mainloop: &mut Mainloop,
    done: &AtomicBool,
    failed: &AtomicBool,
    deadline: Instant,
) -> Result<(), AudioError> {
    loop {
        if failed.load(Ordering::Relaxed) {
            return Err(AudioError::SourceList(
                "the audio server rejected the device query".to_string(),
            ));
        }
        if done.load(Ordering::Relaxed) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(AudioError::SourceList(
                "timed out querying audio input devices".to_string(),
            ));
        }
        pump_mainloop(mainloop)?;
    }
}

fn wait_for_done(
    mainloop: &mut Mainloop,
    done: &AtomicBool,
    deadline: Instant,
) -> Result<(), AudioError> {
    loop {
        if done.load(Ordering::Relaxed) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(AudioError::SourceList(
                "timed out querying audio input devices".to_string(),
            ));
        }
        pump_mainloop(mainloop)?;
    }
}

fn pump_mainloop(mainloop: &mut Mainloop) -> Result<(), AudioError> {
    mainloop
        .prepare(Some(MicroSeconds(MAINLOOP_POLL_US)))
        .map_err(|error| AudioError::SourceList(format!("mainloop prepare: {error}")))?;
    mainloop
        .poll()
        .map_err(|error| AudioError::SourceList(format!("mainloop poll: {error}")))?;
    mainloop
        .dispatch()
        .map_err(|error| AudioError::SourceList(format!("mainloop dispatch: {error}")))?;
    Ok(())
}

/// A blocking PulseAudio/PipeWire capture stream running on its own thread.
///
/// `stop()` waits for the capture thread and returns the recorded samples.
/// Dropping without `stop()` (or calling `cancel()`) signals the thread to
/// finish and discards its result.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Vec<i16>, AudioError>>>,
}

impl Recorder {
    pub fn start(source: Option<String>, max_duration: Duration) -> Result<Self, AudioError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let max_samples = duration_to_samples(max_duration);
        let (startup_tx, startup_rx) = std::sync::mpsc::sync_channel(1);

        let thread = thread::Builder::new()
            .name("zhyn-voice-audio".to_string())
            .spawn(move || capture_loop(source, max_samples, stop_flag, startup_tx))
            .map_err(|error| AudioError::Thread(error.to_string()))?;

        match startup_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(AudioError::Connect(message))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                // Do not join here: a stalled audio server connection can keep
                // the startup thread blocked forever. The detached thread sees
                // the stop flag and exits when the connection attempt returns.
                drop(thread);
                Err(AudioError::StartupTimeout)
            }
        }
    }

    pub fn stop(mut self) -> Result<Vec<i16>, AudioError> {
        self.stop.store(true, Ordering::Relaxed);
        let thread = self
            .thread
            .take()
            .ok_or_else(|| AudioError::Thread("capture thread was already joined".to_string()))?;
        thread
            .join()
            .map_err(|_| AudioError::Thread("capture thread panicked".to_string()))?
    }

    pub fn cancel(self) {
        self.stop.store(true, Ordering::Relaxed);
        // Dropping the JoinHandle detaches the thread; it observes `stop` and
        // exits after its current short read.
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn duration_to_samples(duration: Duration) -> usize {
    usize::try_from(duration.as_millis())
        .unwrap_or(usize::MAX)
        .saturating_mul(SAMPLE_RATE as usize)
        / 1000
}

fn capture_loop(
    source: Option<String>,
    max_samples: usize,
    stop: Arc<AtomicBool>,
    startup_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
) -> Result<Vec<i16>, AudioError> {
    let spec = Spec {
        format: Format::S16le,
        rate: SAMPLE_RATE,
        channels: CHANNELS,
    };
    // libpulse-simple's default record fragment size is about two seconds.
    // That leaves the last seconds of speech unread when a hold-to-talk key is
    // released, so request 20 ms fragments explicitly.
    let buffer_attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: FRAGMENT_BYTES,
    };
    let simple = match Simple::new(
        None,
        "zhyn-voice-ime",
        Direction::Record,
        source.as_deref(),
        "Voice dictation",
        &spec,
        None,
        Some(&buffer_attr),
    ) {
        Ok(simple) => {
            let _ = startup_tx.send(Ok(()));
            simple
        }
        Err(error) => {
            let message = format!("{error}");
            let _ = startup_tx.send(Err(message.clone()));
            return Err(AudioError::Connect(message));
        }
    };

    let read_start = Instant::now();
    let mut samples = Vec::new();
    let mut buffer = [0_u8; CHUNK_BYTES];
    let mut first_read = true;
    while !stop.load(Ordering::Relaxed) && samples.len() < max_samples {
        if let Err(error) = simple.read(&mut buffer) {
            return Err(AudioError::Read(format!("{error}")));
        }
        if first_read {
            first_read = false;
            let latency_ms = simple
                .get_latency()
                .map(|latency| latency.0 as f64 / 1000.0)
                .unwrap_or(-1.0);
            log_debug(format!(
                "audio capture first frame after {} ms; reported latency {:.1} ms",
                read_start.elapsed().as_millis(),
                latency_ms
            ));
        }
        samples.extend(
            buffer
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]])),
        );
    }

    let reason = if stop.load(Ordering::Relaxed) {
        "trigger released"
    } else {
        "max duration reached"
    };
    let latency_ms = simple
        .get_latency()
        .map(|latency| latency.0 as f64 / 1000.0)
        .unwrap_or(-1.0);
    let captured_ms = (samples.len() as u64 * 1000) / u64::from(SAMPLE_RATE);
    log_event(format!(
        "audio capture loop ended ({reason}): {captured_ms} ms of samples over {} ms wall; reported latency {:.1} ms",
        read_start.elapsed().as_millis(),
        latency_ms
    ));

    if samples.len() > max_samples {
        samples.truncate(max_samples);
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_output_has_valid_header_and_round_trips() {
        let clip = AudioClip::new(vec![0, 100, -100, i16::MAX, i16::MIN]);
        let wav = clip.to_wav().unwrap();
        assert!(wav.starts_with(b"RIFF"));
        assert_eq!(&wav[8..12], b"WAVE");

        let mut reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
        assert_eq!(reader.spec().channels, 1);
        assert_eq!(reader.spec().sample_rate, SAMPLE_RATE);
        assert_eq!(reader.spec().bits_per_sample, 16);
        let decoded: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        assert_eq!(decoded, clip.samples);
    }

    #[test]
    fn duration_uses_sample_rate() {
        let clip = AudioClip::new(vec![0; SAMPLE_RATE as usize / 2]);
        assert_eq!(clip.duration(), Duration::from_millis(500));
    }

    #[test]
    fn levels_report_peak_and_rms() {
        let half_scale = (32767.0_f64 * 0.5).round() as i16;
        let (peak_db, rms_db) = levels_db(&[half_scale, -half_scale]);
        assert!((peak_db - (-6.02)).abs() < 0.02);
        assert!((rms_db - (-6.02)).abs() < 0.02);

        let (peak_db, rms_db) = levels_db(&[0, 0]);
        assert!(peak_db.is_infinite() && peak_db.is_sign_negative());
        assert!(rms_db.is_infinite() && rms_db.is_sign_negative());
    }

    #[test]
    fn source_labels_identify_configured_and_default_devices() {
        let sources = vec![
            AudioSource {
                name: "alsa_input.builtin".to_string(),
                description: "Built-in Microphone".to_string(),
                is_default: true,
            },
            AudioSource {
                name: "alsa_input.webcam".to_string(),
                description: "Webcam Microphone".to_string(),
                is_default: false,
            },
        ];
        assert_eq!(
            source_label_from_sources(None, &sources),
            "Built-in Microphone (alsa_input.builtin)"
        );
        assert_eq!(
            source_label_from_sources(Some("alsa_input.webcam"), &sources),
            "Webcam Microphone (alsa_input.webcam)"
        );
        assert_eq!(
            source_label_from_sources(Some("alsa_input.missing"), &sources),
            "alsa_input.missing (not currently listed)"
        );
        assert_eq!(
            source_label_from_sources(None, &[]),
            "system default (no input reported)"
        );
    }
}
