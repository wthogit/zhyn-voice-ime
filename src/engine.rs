use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ibus_engine::ibus::{
    IBusEngine, IBusEngineBackend, IBusFactory, IBusModifierState, IBusPreeditFocusMode,
};
use tokio::sync::Mutex;
use xkeysym::{KeyCode, Keysym};
use zbus::object_server::SignalEmitter;
use zbus::{ObjectServer, fdo};

use crate::audio::{AudioClip, Recorder, levels_db, resolve_source_label};
use crate::config::TriggerMode;
use crate::diag::{debug_artifacts_dir, log_debug, log_error, log_event, log_transcript};
use crate::feedback::{cue_start, cue_stop, notify_error};
use crate::runtime::AppRuntime;
use crate::stt::SttProvider;

pub const ENGINE_NAME: &str = "zhyn-voice";
pub const COMPONENT_NAME: &str = "org.zhynai.VoiceIme";

const PREEDIT_TEXT: &str = "Transcribing…";
const PREEDIT_GRACE: Duration = Duration::from_millis(250);

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Recording {
        session: u64,
        recorder: Recorder,
    },
    Transcribing {
        session: u64,
        cancel: Arc<AtomicBool>,
    },
}

impl Phase {
    fn label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Recording { .. } => "recording",
            Self::Transcribing { .. } => "transcribing",
        }
    }
}

#[derive(Default)]
struct EngineState {
    trigger_down: bool,
    next_session: u64,
    phase: Phase,
    preedit_allowed_session: Option<u64>,
    preedit_visible_session: Option<u64>,
}

impl EngineState {
    fn finish_if_current(&mut self, session: u64) {
        if matches!(self.phase, Phase::Transcribing { session: current, .. } if current == session)
        {
            self.phase = Phase::Idle;
        }
    }

    fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }
}

pub struct VoiceEngine {
    runtime: Arc<AppRuntime>,
    state: Arc<Mutex<EngineState>>,
    preedit_io: Arc<Mutex<()>>,
}

impl VoiceEngine {
    pub fn new(runtime: Arc<AppRuntime>) -> Self {
        Self {
            runtime,
            state: Arc::new(Mutex::new(EngineState::default())),
            preedit_io: Arc::new(Mutex::new(())),
        }
    }

    fn notifications_enabled(&self) -> bool {
        self.runtime.config.feedback.notifications
    }

    fn start_recording(&self, state: &mut EngineState) {
        if self.runtime.provider.is_none() {
            let message = self
                .runtime
                .startup_error
                .clone()
                .unwrap_or_else(|| "STT provider is not configured".to_string());
            notify_error(self.notifications_enabled(), &message);
            return;
        }

        let source = {
            let source = self.runtime.config.audio.source.trim();
            (!source.is_empty()).then(|| source.to_string())
        };
        let configured_source = source.as_deref().unwrap_or("system default").to_string();
        let effective_source = match resolve_source_label(source.as_deref()) {
            Ok(label) => label,
            Err(error) => {
                log_debug(format!("audio source resolution failed: {error}"));
                configured_source.clone()
            }
        };
        log_event(format!(
            "audio capture starting (configured source: {configured_source}; effective source: {effective_source})"
        ));
        let capture_start = Instant::now();
        match Recorder::start(source, self.runtime.max_recording) {
            Ok(recorder) => {
                state.next_session = state.next_session.wrapping_add(1);
                let session = state.next_session;
                state.phase = Phase::Recording { session, recorder };
                log_event(format!(
                    "recording started (session {session}); source: {effective_source}; startup {} ms",
                    capture_start.elapsed().as_millis()
                ));
                cue_start(self.runtime.config.feedback.sounds);
            }
            Err(error) => {
                notify_error(
                    self.notifications_enabled(),
                    &format!("cannot start audio capture: {error}"),
                );
            }
        }
    }

    fn stop_recording(&self, state: &mut EngineState, se: SignalEmitter<'_>) {
        let Phase::Recording { session, recorder } =
            std::mem::replace(&mut state.phase, Phase::Idle)
        else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        cue_stop(self.runtime.config.feedback.sounds);
        state.phase = Phase::Transcribing {
            session,
            cancel: Arc::clone(&cancel),
        };
        let notifications = self.notifications_enabled();
        let runtime = Arc::clone(&self.runtime);
        let engine_state = Arc::clone(&self.state);
        let Some(provider) = runtime.provider.clone() else {
            state.phase = Phase::Idle;
            notify_error(notifications, "STT provider is not configured");
            return;
        };
        state.preedit_allowed_session = Some(session);
        state.preedit_visible_session = None;
        log_event(format!(
            "recording stopped (session {session}); transcribing"
        ));
        let preedit_io = Arc::clone(&self.preedit_io);
        tokio::spawn(run_transcription(
            TranscriptionResources {
                engine_state,
                preedit_io,
                se: se.into_owned(),
            },
            runtime,
            provider,
            session,
            cancel,
            recorder,
        ));
    }

    fn cancel_active(&self, state: &mut EngineState) -> Option<u64> {
        state.trigger_down = false;
        state.preedit_allowed_session = None;
        let previous = std::mem::replace(&mut state.phase, Phase::Idle);
        match previous {
            Phase::Idle => None,
            Phase::Recording { session, recorder } => {
                recorder.cancel();
                log_event(format!("recording cancelled (session {session})"));
                Some(session)
            }
            Phase::Transcribing { session, cancel } => {
                cancel.store(true, Ordering::Relaxed);
                log_event(format!("transcription cancelled (session {session})"));
                Some(session)
            }
        }
    }
}

struct TranscriptionResources {
    engine_state: Arc<Mutex<EngineState>>,
    preedit_io: Arc<Mutex<()>>,
    se: SignalEmitter<'static>,
}

async fn run_transcription(
    resources: TranscriptionResources,
    runtime: Arc<AppRuntime>,
    provider: Arc<dyn SttProvider>,
    session: u64,
    cancel: Arc<AtomicBool>,
    recorder: Recorder,
) {
    let TranscriptionResources {
        engine_state,
        preedit_io,
        se,
    } = resources;
    let notifications = runtime.config.feedback.notifications;

    let stopped = tokio::task::spawn_blocking(move || recorder.stop()).await;
    let samples = match stopped {
        Ok(Ok(samples)) => samples,
        Ok(Err(error)) => {
            if !cancel.load(Ordering::Relaxed) {
                notify_error(notifications, &format!("audio capture failed: {error}"));
            }
            finish_session(&engine_state, &preedit_io, &se, session).await;
            return;
        }
        Err(error) => {
            if !cancel.load(Ordering::Relaxed) {
                notify_error(
                    notifications,
                    &format!("audio capture task failed: {error}"),
                );
            }
            finish_session(&engine_state, &preedit_io, &se, session).await;
            return;
        }
    };

    if cancel.load(Ordering::Relaxed) {
        finish_session(&engine_state, &preedit_io, &se, session).await;
        return;
    }

    let clip = AudioClip::new(samples);
    let (peak_db, rms_db) = levels_db(&clip.samples);
    log_debug(format!(
        "captured {:.0} ms (session {session}); peak {peak_db:.1} dBFS, rms {rms_db:.1} dBFS; gate threshold {:.1} dBFS",
        clip.duration().as_millis(),
        runtime.config.audio.silence_threshold_db
    ));
    if runtime.config.debug.save_audio {
        if let Some(path) = save_debug_wav(&clip, session, "raw") {
            log_debug(format!(
                "debug audio saved (session {session}, raw): {}",
                path.display()
            ));
        } else {
            log_error(format!("debug audio save failed (session {session}, raw)"));
        }
    }
    let gated = match runtime.speech_gate.gate(&clip) {
        Ok(gated) => {
            log_event(format!(
                "speech gate passed (session {session}); gated {} ms",
                gated.duration().as_millis()
            ));
            if runtime.config.debug.save_audio {
                if let Some(path) = save_debug_wav(&gated, session, "gated") {
                    log_debug(format!(
                        "debug audio saved (session {session}, gated): {}",
                        path.display()
                    ));
                } else {
                    log_error(format!(
                        "debug audio save failed (session {session}, gated)"
                    ));
                }
            }
            gated
        }
        Err(error) => {
            notify_error(notifications, &error.to_string());
            finish_session(&engine_state, &preedit_io, &se, session).await;
            return;
        }
    };
    let stt_started = Instant::now();
    let (provider_id, model) = match runtime.config.stt.active() {
        Ok(profile) => (profile.provider.as_str(), profile.model.as_str()),
        Err(_) => ("unknown", "unknown"),
    };
    log_event(format!(
        "STT request starting (session {session}, profile={}, provider={provider_id}, \
         model={model}, audio={:.0} ms)",
        runtime.config.stt.active_profile,
        gated.duration().as_millis()
    ));
    let provider_future = provider.transcribe(&gated);
    tokio::pin!(provider_future);
    let result = if runtime.config.feedback.preedit_progress {
        let grace = tokio::time::sleep(PREEDIT_GRACE);
        tokio::pin!(grace);
        tokio::select! {
            result = &mut provider_future => result,
            _ = &mut grace => {
                show_preedit_if_allowed(&engine_state, &preedit_io, &se, session).await;
                (&mut provider_future).await
            }
        }
    } else {
        provider_future.await
    };
    let text = match result {
        Ok(text) => {
            let chars = text.chars().count();
            log_event(format!(
                "STT response received (session {session}) after {} ms; {chars} chars",
                stt_started.elapsed().as_millis()
            ));
            if runtime.config.debug.log_transcripts {
                log_transcript(format!(
                    "STT transcript (debug, session {session}): {text:?}"
                ));
            }
            text
        }
        Err(error) => {
            log_error(format!(
                "STT request failed (session {session}) after {} ms: {error}",
                stt_started.elapsed().as_millis()
            ));
            suppress_preedit_for_session(&engine_state, &preedit_io, &se, session).await;
            if !cancel.load(Ordering::Relaxed) {
                notify_error(notifications, &error.to_string());
            }
            finish_session(&engine_state, &preedit_io, &se, session).await;
            return;
        }
    };

    if cancel.load(Ordering::Relaxed) {
        log_event(format!(
            "discarding STT result (session {session}) because the session was cancelled"
        ));
        finish_session(&engine_state, &preedit_io, &se, session).await;
        return;
    }

    suppress_preedit_for_session(&engine_state, &preedit_io, &se, session).await;
    let still_current = {
        let state = engine_state.lock().await;
        matches!(
            state.phase,
            Phase::Transcribing { session: current, .. } if current == session
        )
    };
    if !still_current {
        log_event(format!(
            "not committing (session {session}): engine state is no longer transcribing"
        ));
        return;
    }

    log_event(format!(
        "calling commit_text (session {session}, {} chars)",
        text.chars().count()
    ));
    match <VoiceEngine as IBusEngineBackend>::commit_text(&se, text).await {
        Ok(()) => log_event(format!("committed transcript (session {session})")),
        Err(error) => {
            notify_error(
                notifications,
                &format!("could not insert the transcript: {error}"),
            );
        }
    }
    finish_session(&engine_state, &preedit_io, &se, session).await;
}

fn save_debug_wav(clip: &AudioClip, session: u64, stage: &str) -> Option<PathBuf> {
    let dir = debug_artifacts_dir()?;
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    let path = dir.join(format!("capture-{timestamp}-session{session}-{stage}.wav"));
    let wav = match clip.to_wav() {
        Ok(wav) => wav,
        Err(error) => {
            log_error(format!("debug WAV encoding failed: {error}"));
            return None;
        }
    };
    std::fs::write(&path, wav).ok()?;
    Some(path)
}

async fn finish_session(
    engine_state: &Arc<Mutex<EngineState>>,
    preedit_io: &Arc<Mutex<()>>,
    se: &SignalEmitter<'_>,
    session: u64,
) {
    suppress_preedit_for_session(engine_state, preedit_io, se, session).await;
    let mut state = engine_state.lock().await;
    state.finish_if_current(session);
}

async fn show_preedit_if_allowed(
    engine_state: &Arc<Mutex<EngineState>>,
    preedit_io: &Arc<Mutex<()>>,
    se: &SignalEmitter<'_>,
    session: u64,
) {
    let _io = preedit_io.lock().await;
    let visible = {
        let mut state = engine_state.lock().await;
        let current_transcribing = matches!(
            state.phase,
            Phase::Transcribing { session: current, .. } if current == session
        );
        if state.preedit_allowed_session == Some(session)
            && state.preedit_visible_session.is_none()
            && current_transcribing
        {
            state.preedit_visible_session = Some(session);
            true
        } else {
            false
        }
    };
    if !visible {
        return;
    }

    let cursor_pos = PREEDIT_TEXT.chars().count() as u32;
    if let Err(error) = <VoiceEngine as IBusEngineBackend>::update_preedit_text(
        se,
        PREEDIT_TEXT.to_string(),
        cursor_pos,
        true,
        IBusPreeditFocusMode::Clear,
    )
    .await
    {
        log_error(format!(
            "preedit status show failed (session {session}): {error}"
        ));
        let mut state = engine_state.lock().await;
        if state.preedit_visible_session == Some(session) {
            state.preedit_visible_session = None;
        }
    } else {
        log_debug(format!("preedit status shown (session {session})"));
    }
}

async fn hide_visible_preedit_for_session(
    engine_state: &Arc<Mutex<EngineState>>,
    preedit_io: &Arc<Mutex<()>>,
    se: &SignalEmitter<'_>,
    session: u64,
) {
    let _io = preedit_io.lock().await;
    let visible = {
        let mut state = engine_state.lock().await;
        if state.preedit_visible_session == Some(session) {
            state.preedit_visible_session.take()
        } else {
            None
        }
    };
    if visible.is_some() {
        hide_preedit(se, session).await;
    }
}

async fn suppress_preedit_for_session(
    engine_state: &Arc<Mutex<EngineState>>,
    preedit_io: &Arc<Mutex<()>>,
    se: &SignalEmitter<'_>,
    session: u64,
) {
    let _io = preedit_io.lock().await;
    let visible = {
        let mut state = engine_state.lock().await;
        if state.preedit_allowed_session == Some(session) {
            state.preedit_allowed_session = None;
        }
        if state.preedit_visible_session == Some(session) {
            state.preedit_visible_session.take()
        } else {
            None
        }
    };
    if visible.is_some() {
        hide_preedit(se, session).await;
    }
}

async fn hide_preedit(se: &SignalEmitter<'_>, session: u64) {
    if let Err(error) = <VoiceEngine as IBusEngineBackend>::update_preedit_text(
        se,
        String::new(),
        0,
        false,
        IBusPreeditFocusMode::Clear,
    )
    .await
    {
        log_error(format!(
            "preedit status hide failed (session {session}): {error}"
        ));
    } else {
        log_debug(format!("preedit status hidden (session {session})"));
    }
}

impl IBusEngine for VoiceEngine {
    async fn process_key_event(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
        keyval: Keysym,
        keycode: KeyCode,
        state: IBusModifierState,
    ) -> fdo::Result<bool> {
        let down = state.is_keydown();

        if keyval == Keysym::Escape {
            if !down {
                return Ok(false);
            }
            let cancelled = {
                let mut inner = self.state.lock().await;
                if inner.is_idle() {
                    return Ok(false);
                }
                self.cancel_active(&mut inner)
            };
            if let Some(session) = cancelled {
                suppress_preedit_for_session(&self.state, &self.preedit_io, &se, session).await;
            }
            return Ok(true);
        }

        if keyval != self.runtime.trigger_key {
            let visible_session = {
                let state = self.state.lock().await;
                state.preedit_visible_session
            };
            if let Some(session) = visible_session {
                hide_visible_preedit_for_session(&self.state, &self.preedit_io, &se, session).await;
            }
            return Ok(false);
        }

        let mut inner = self.state.lock().await;
        if self.runtime.test_markers {
            if down {
                if inner.trigger_down {
                    return Ok(true);
                }
                inner.trigger_down = true;
                let _ = <VoiceEngine as IBusEngineBackend>::commit_text(
                    &se,
                    "[zhyn-voice F9 down] ".to_string(),
                )
                .await;
            } else {
                if !inner.trigger_down {
                    return Ok(true);
                }
                inner.trigger_down = false;
                let _ = <VoiceEngine as IBusEngineBackend>::commit_text(
                    &se,
                    "[zhyn-voice F9 up] ".to_string(),
                )
                .await;
            }
            return Ok(true);
        }

        if down {
            if inner.trigger_down {
                return Ok(true);
            }
            inner.trigger_down = true;
            match self.runtime.trigger_mode {
                TriggerMode::Hold => {
                    if inner.is_idle() {
                        self.start_recording(&mut inner);
                    }
                }
                TriggerMode::Toggle => {
                    if inner.is_idle() {
                        self.start_recording(&mut inner);
                    } else if matches!(inner.phase, Phase::Recording { .. }) {
                        log_debug(format!("trigger pressed (keycode {})", keycode.raw()));
                        self.stop_recording(&mut inner, se);
                        return Ok(true);
                    }
                }
            }
        } else {
            if !inner.trigger_down {
                return Ok(true);
            }
            inner.trigger_down = false;
            if self.runtime.trigger_mode == TriggerMode::Hold
                && matches!(inner.phase, Phase::Recording { .. })
            {
                log_debug(format!("trigger released (keycode {})", keycode.raw()));
                self.stop_recording(&mut inner, se);
            }
        }
        Ok(true)
    }

    async fn focus_in(
        &mut self,
        _se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        log_debug("focus_in");
        Ok(())
    }

    async fn focus_out(
        &mut self,
        se: SignalEmitter<'_>,
        _server: &ObjectServer,
    ) -> fdo::Result<()> {
        let session_to_suppress;
        {
            let mut state = self.state.lock().await;
            if matches!(state.phase, Phase::Recording { .. }) {
                log_event("focus_out while recording; cancelling capture");
                session_to_suppress = self.cancel_active(&mut state);
            } else if let Phase::Transcribing { session, .. } = &state.phase {
                log_event("focus_out while transcribing; keeping the in-flight transcription");
                session_to_suppress = Some(*session);
            } else {
                log_debug("focus_out (idle)");
                session_to_suppress = None;
            }
        }
        if let Some(session) = session_to_suppress {
            suppress_preedit_for_session(&self.state, &self.preedit_io, &se, session).await;
        }
        Ok(())
    }

    async fn reset(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        let session = {
            let state = self.state.lock().await;
            log_debug(format!(
                "reset ({}); keeping the current session",
                state.phase.label()
            ));
            match &state.phase {
                Phase::Transcribing { session, .. } => Some(*session),
                _ => None,
            }
        };
        if let Some(session) = session {
            suppress_preedit_for_session(&self.state, &self.preedit_io, &se, session).await;
        }
        Ok(())
    }

    async fn enable(&mut self, _se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        log_debug("enable");
        Ok(())
    }

    async fn disable(&mut self, se: SignalEmitter<'_>, _server: &ObjectServer) -> fdo::Result<()> {
        log_debug("disable");
        let cancelled = {
            let mut state = self.state.lock().await;
            self.cancel_active(&mut state)
        };
        if let Some(session) = cancelled {
            suppress_preedit_for_session(&self.state, &self.preedit_io, &se, session).await;
        }
        Ok(())
    }
}

pub struct VoiceEngineFactory {
    runtime: Arc<AppRuntime>,
}

impl VoiceEngineFactory {
    pub fn new(runtime: Arc<AppRuntime>) -> Self {
        Self { runtime }
    }
}

impl IBusFactory<VoiceEngine> for VoiceEngineFactory {
    fn create_engine(&mut self, name: String) -> Result<VoiceEngine, String> {
        if name == ENGINE_NAME {
            Ok(VoiceEngine::new(Arc::clone(&self.runtime)))
        } else {
            Err(format!("unknown engine: {name}"))
        }
    }
}
