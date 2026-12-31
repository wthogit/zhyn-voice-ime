use std::sync::Arc;
use std::time::Duration;

use xkeysym::Keysym;

use crate::adapters;
use crate::config::{Config, SttProfile};
use crate::diag::{log_error, log_event, set_log_level};
use crate::secrets;
use crate::speech_gate::SpeechGate;
use crate::stt::{OpenAiAudioJsonSttProvider, OpenAiAudioMultipartSttProvider, SttProvider};

/// Process-wide runtime shared by all IBus engine instances.
pub struct AppRuntime {
    pub config: Config,
    pub trigger_mode: crate::config::TriggerMode,
    pub trigger_key: Keysym,
    pub provider: Option<Arc<dyn SttProvider>>,
    pub startup_error: Option<String>,
    pub speech_gate: SpeechGate,
    pub max_recording: Duration,
    pub test_markers: bool,
}

impl AppRuntime {
    pub fn load() -> Self {
        let (config, error) = match Config::load() {
            Ok(config) => (config, None),
            Err(error) => (Config::default(), Some(error.to_string())),
        };
        Self::from_config(config, error)
    }

    pub fn from_config(config: Config, mut startup_error: Option<String>) -> Self {
        set_log_level(config.debug.log_level);
        let trigger_key = match config.trigger.keysym() {
            Ok(key) => key,
            Err(error) => {
                if startup_error.is_none() {
                    startup_error = Some(error.to_string());
                }
                Keysym::F9
            }
        };

        let provider = if startup_error.is_none() {
            match config.stt.active() {
                Ok(profile) => match profile.validate() {
                    Ok(()) => match build_provider(profile) {
                        Ok(provider) => Some(provider),
                        Err(error) => {
                            startup_error = Some(error);
                            None
                        }
                    },
                    Err(error) => {
                        startup_error = Some(error.to_string());
                        None
                    }
                },
                Err(error) => {
                    startup_error = Some(error.to_string());
                    None
                }
            }
        } else {
            None
        };

        if let Some(error) = &startup_error {
            log_error(format!("runtime startup error: {error}"));
        } else {
            let (profile_name, provider_name, adapter_id, model) = match config.stt.active() {
                Ok(profile) => (
                    config.stt.active_profile.as_str(),
                    profile.provider.as_str(),
                    profile.adapter.as_str(),
                    profile.model.as_str(),
                ),
                Err(_) => ("unknown", "unknown", "unknown", "unknown"),
            };
            log_event(format!(
                "runtime ready: profile={profile_name} provider={provider_name} \
                 adapter={adapter_id} model={model} \
                 trigger={trigger_key:?} mode={:?} \
                 audio_source={} log_level={}",
                config.trigger.mode,
                if config.audio.source.trim().is_empty() {
                    "system default"
                } else {
                    config.audio.source.trim()
                },
                config.debug.log_level.as_str()
            ));
        }

        let trigger_mode = config.trigger.mode;
        let speech_gate = SpeechGate::new(
            config.audio.silence_threshold_db,
            config.audio.min_speech_ms,
        );
        let max_recording = Duration::from_secs(config.audio.max_recording_s.max(1));
        let test_markers = std::env::var_os("ZHYN_VOICE_TEST_MARKERS").is_some();

        Self {
            config,
            trigger_mode,
            trigger_key,
            provider,
            startup_error,
            speech_gate,
            max_recording,
            test_markers,
        }
    }
}

pub fn build_provider(profile: &SttProfile) -> Result<Arc<dyn SttProvider>, String> {
    match adapters::canonical_id(&profile.adapter) {
        adapters::OPENAI_AUDIO_JSON_ID => {
            let api_key = secrets::api_key(&secrets::KeyringStore, &profile.credential)
                .map_err(|error| error.to_string())?;
            let provider = OpenAiAudioJsonSttProvider::new(
                api_key,
                &profile.base_url,
                &profile.model,
                &profile.normalized_language(),
                profile.timeout_s,
            )
            .map_err(|error| error.to_string())?;
            Ok(Arc::new(provider))
        }
        adapters::OPENAI_AUDIO_MULTIPART_ID => {
            let api_key = secrets::api_key(&secrets::KeyringStore, &profile.credential)
                .map_err(|error| error.to_string())?;
            let provider = OpenAiAudioMultipartSttProvider::new(
                api_key,
                &profile.base_url,
                &profile.model,
                &profile.normalized_language(),
                profile.timeout_s,
            )
            .map_err(|error| error.to_string())?;
            Ok(Arc::new(provider))
        }
        other => Err(format!(
            "unsupported STT adapter {other:?}; supported adapters: {}",
            adapters::ADAPTERS
                .iter()
                .map(|adapter| adapter.id)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_adapter_is_reported() {
        let mut config = Config::default();
        config.stt.get_mut("default").unwrap().adapter = "not-an-adapter".to_string();
        let runtime = AppRuntime::from_config(config, None);
        assert!(runtime.provider.is_none());
        assert!(
            runtime
                .startup_error
                .as_deref()
                .is_some_and(|error| error.contains("unsupported STT adapter"))
        );
    }
}
