use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use xkeysym::Keysym;

use crate::adapters;
use crate::diag::LogLevel;

const NEW_STT_KEYS: [&str; 2] = ["active_profile", "profiles"];
const LEGACY_STT_KEYS: [&str; 6] = [
    "provider",
    "base_url",
    "model",
    "language",
    "timeout_s",
    "credential",
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read config {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot parse config {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("cannot write config {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("{0}")]
    Validation(String),
    #[error(
        "unsupported trigger key {0:?}; supported trigger keys are F1 through F12 (for example \"F9\")"
    )]
    UnsupportedKey(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TriggerMode {
    #[default]
    Hold,
    Toggle,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct TriggerConfig {
    pub mode: TriggerMode,
    pub key: String,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            mode: TriggerMode::Hold,
            key: "F9".to_string(),
        }
    }
}

impl TriggerConfig {
    pub fn keysym(&self) -> Result<Keysym, ConfigError> {
        parse_trigger_key(&self.key)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SttProfile {
    /// User-chosen name for the platform serving the model.
    pub provider: String,
    /// Request adapter that implements the provider platform integration.
    #[serde(default = "default_adapter_id")]
    pub adapter: String,
    pub base_url: String,
    pub model: String,
    pub language: String,
    pub credential: String,
    pub timeout_s: f64,
}

impl Default for SttProfile {
    fn default() -> Self {
        Self::for_adapter(adapters::default_adapter())
    }
}

fn default_adapter_id() -> String {
    adapters::default_adapter().id.to_string()
}

impl SttProfile {
    /// Build a profile from an adapter's optional starting values.
    ///
    /// Protocol adapters without provider-specific preset values produce an
    /// incomplete profile; validation still requires the caller to fill in the
    /// provider label, endpoint, model, and credential.
    pub fn for_adapter(adapter: &adapters::AdapterInfo) -> Self {
        Self {
            provider: adapter.default_provider.unwrap_or_default().to_string(),
            adapter: adapter.id.to_string(),
            base_url: adapter.default_base_url.unwrap_or_default().to_string(),
            model: adapter.default_model.unwrap_or_default().to_string(),
            language: String::new(),
            credential: adapter.default_credential.unwrap_or_default().to_string(),
            timeout_s: 30.0,
        }
    }

    /// Canonical recognition language: empty means automatic/provider default.
    pub fn normalized_language(&self) -> String {
        adapters::normalize_language(&self.language)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        validate_provider_name(&self.provider)?;
        let adapter = adapters::find_adapter(&self.adapter).ok_or_else(|| {
            ConfigError::Validation(format!(
                "unsupported STT adapter {:?}; supported adapters: {}",
                self.adapter,
                adapters::ADAPTERS
                    .iter()
                    .map(|adapter| adapter.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;

        if self.base_url.trim().is_empty() {
            return Err(ConfigError::Validation(
                "STT base URL must not be empty".to_string(),
            ));
        }
        let base_url = reqwest::Url::parse(self.base_url.trim()).map_err(|error| {
            ConfigError::Validation(format!("STT base URL is invalid: {error}"))
        })?;
        if base_url.scheme() != "https"
            && !(base_url.scheme() == "http" && is_loopback_host(base_url.host_str()))
        {
            return Err(ConfigError::Validation(
                "STT base URL must use https; plain http is allowed only for loopback \
                 test endpoints (localhost, 127.0.0.1, or ::1)"
                    .to_string(),
            ));
        }
        if self.model.trim().is_empty() {
            return Err(ConfigError::Validation(
                "STT model must not be empty".to_string(),
            ));
        }
        let timeout = Duration::try_from_secs_f64(self.timeout_s)
            .ok()
            .filter(|duration| !duration.is_zero());
        if !self.timeout_s.is_finite() || self.timeout_s <= 0.0 || timeout.is_none() {
            return Err(ConfigError::Validation(
                "STT timeout_s must be a positive finite number within the supported range"
                    .to_string(),
            ));
        }

        if self.credential.trim().is_empty() {
            if adapter.requires_credential {
                return Err(ConfigError::Validation(format!(
                    "STT adapter {:?} requires a credential ID",
                    self.adapter
                )));
            }
        } else {
            validate_identifier("credential", &self.credential)?;
        }

        adapters::validate_language(adapter, &self.language).map_err(ConfigError::Validation)?;
        Ok(())
    }
}

fn is_loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("localhost" | "127.0.0.1" | "::1" | "[::1]"))
}

fn validate_provider_name(value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Err(ConfigError::Validation(
            "STT provider name must not be empty".to_string(),
        ));
    }
    if value.chars().count() > 64 {
        return Err(ConfigError::Validation(
            "STT provider name must be at most 64 characters".to_string(),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(ConfigError::Validation(
            "STT provider name must not contain control characters".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SttSection {
    pub active_profile: String,
    pub profiles: BTreeMap<String, SttProfile>,
}

impl Default for SttSection {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_string(), SttProfile::default());
        Self {
            active_profile: "default".to_string(),
            profiles,
        }
    }
}

impl SttSection {
    pub fn active(&self) -> Result<&SttProfile, ConfigError> {
        self.profiles.get(&self.active_profile).ok_or_else(|| {
            ConfigError::Validation(format!(
                "active STT profile {:?} does not exist; available profiles: {}",
                self.active_profile,
                self.profile_names()
            ))
        })
    }

    pub fn get(&self, name: &str) -> Result<&SttProfile, ConfigError> {
        self.profiles.get(name).ok_or_else(|| {
            ConfigError::Validation(format!(
                "STT profile {name:?} not found; available profiles: {}",
                self.profile_names()
            ))
        })
    }

    pub fn get_mut(&mut self, name: &str) -> Result<&mut SttProfile, ConfigError> {
        if !self.profiles.contains_key(name) {
            return Err(ConfigError::Validation(format!(
                "STT profile {name:?} not found; available profiles: {}",
                self.profile_names()
            )));
        }
        Ok(self
            .profiles
            .get_mut(name)
            .expect("profile was checked above"))
    }

    pub fn set_active(&mut self, name: &str) -> Result<(), ConfigError> {
        validate_identifier("profile name", name)?;
        if !self.profiles.contains_key(name) {
            return Err(ConfigError::Validation(format!(
                "STT profile {name:?} not found; available profiles: {}",
                self.profile_names()
            )));
        }
        self.active_profile = name.to_string();
        Ok(())
    }

    pub fn insert_profile(&mut self, name: &str, profile: SttProfile) -> Result<(), ConfigError> {
        validate_identifier("profile name", name)?;
        if self.profiles.contains_key(name) {
            return Err(ConfigError::Validation(format!(
                "STT profile {name:?} already exists"
            )));
        }
        profile.validate()?;
        self.profiles.insert(name.to_string(), profile);
        Ok(())
    }

    pub fn remove_profile(&mut self, name: &str) -> Result<(), ConfigError> {
        if !self.profiles.contains_key(name) {
            return Err(ConfigError::Validation(format!(
                "STT profile {name:?} not found; available profiles: {}",
                self.profile_names()
            )));
        }
        if name == self.active_profile {
            return Err(ConfigError::Validation(format!(
                "STT profile {name:?} is active; switch to another profile before removing it"
            )));
        }
        self.profiles.remove(name);
        Ok(())
    }

    pub fn credential_users(&self, credential: &str) -> Vec<&str> {
        self.profiles
            .iter()
            .filter_map(|(name, profile)| {
                (profile.credential == credential).then_some(name.as_str())
            })
            .collect()
    }

    fn validate_structure(&self) -> Result<(), ConfigError> {
        if self.profiles.is_empty() {
            return Err(ConfigError::Validation(
                "at least one STT profile is required".to_string(),
            ));
        }
        for name in self.profiles.keys() {
            validate_identifier("profile name", name)?;
        }
        if self.active_profile.trim().is_empty() {
            return Err(ConfigError::Validation(
                "stt.active_profile must not be empty".to_string(),
            ));
        }
        if !self.profiles.contains_key(&self.active_profile) {
            return Err(ConfigError::Validation(format!(
                "active STT profile {:?} does not exist; available profiles: {}",
                self.active_profile,
                self.profile_names()
            )));
        }
        Ok(())
    }

    fn profile_names(&self) -> String {
        if self.profiles.is_empty() {
            return "none".to_string();
        }
        self.profiles.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AudioConfig {
    pub source: String,
    pub silence_threshold_db: f32,
    pub min_speech_ms: u64,
    pub max_recording_s: u64,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            source: String::new(),
            silence_threshold_db: -65.0,
            min_speech_ms: 300,
            max_recording_s: 120,
        }
    }
}

impl AudioConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.source.chars().count() > 256 {
            return Err(ConfigError::Validation(
                "audio source must be at most 256 characters".to_string(),
            ));
        }
        if self.source.chars().any(char::is_control) {
            return Err(ConfigError::Validation(
                "audio source must not contain control characters".to_string(),
            ));
        }
        if !self.silence_threshold_db.is_finite()
            || !(-100.0..=0.0).contains(&self.silence_threshold_db)
        {
            return Err(ConfigError::Validation(
                "silence_threshold_db must be a finite number between -100 and 0".to_string(),
            ));
        }
        if !(50..=10_000).contains(&self.min_speech_ms) {
            return Err(ConfigError::Validation(
                "min_speech_ms must be between 50 and 10000".to_string(),
            ));
        }
        if !(1..=600).contains(&self.max_recording_s) {
            return Err(ConfigError::Validation(
                "max_recording_s must be between 1 and 600".to_string(),
            ));
        }
        if self.min_speech_ms > self.max_recording_s.saturating_mul(1000) {
            return Err(ConfigError::Validation(
                "min_speech_ms must not exceed max_recording_s".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct FeedbackConfig {
    pub sounds: bool,
    pub notifications: bool,
    pub preedit_progress: bool,
}

impl Default for FeedbackConfig {
    fn default() -> Self {
        Self {
            sounds: true,
            notifications: true,
            preedit_progress: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DebugConfig {
    pub save_audio: bool,
    pub log_transcripts: bool,
    pub log_level: LogLevel,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Config {
    pub trigger: TriggerConfig,
    pub stt: SttSection,
    pub audio: AudioConfig,
    pub feedback: FeedbackConfig,
    pub debug: DebugConfig,
}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => parse_config(&text).map_err(|message| ConfigError::Parse {
                path: path.to_path_buf(),
                message,
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(ConfigError::Read {
                path: path.to_path_buf(),
                source: error,
            }),
        }
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to(&config_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        self.stt.validate_structure()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(value) = std::env::var_os("XDG_CONFIG_HOME") {
        if !value.is_empty() {
            return PathBuf::from(value).join("zhyn-voice-ime");
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".config").join("zhyn-voice-ime")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn validate_identifier(kind: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() {
        return Err(ConfigError::Validation(format!("{kind} must not be empty")));
    }
    if value.len() > 64 {
        return Err(ConfigError::Validation(format!(
            "{kind} {value:?} must be at most 64 characters"
        )));
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
    {
        return Err(ConfigError::Validation(format!(
            "{kind} {value:?} may contain only ASCII letters, digits, '.', '_' and '-'"
        )));
    }
    Ok(())
}

fn parse_trigger_key(name: &str) -> Result<Keysym, ConfigError> {
    let key = match name.trim().to_ascii_lowercase().as_str() {
        "f1" => Keysym::F1,
        "f2" => Keysym::F2,
        "f3" => Keysym::F3,
        "f4" => Keysym::F4,
        "f5" => Keysym::F5,
        "f6" => Keysym::F6,
        "f7" => Keysym::F7,
        "f8" => Keysym::F8,
        "f9" => Keysym::F9,
        "f10" => Keysym::F10,
        "f11" => Keysym::F11,
        "f12" => Keysym::F12,
        _ => return Err(ConfigError::UnsupportedKey(name.to_string())),
    };
    Ok(key)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ConfigFile {
    trigger: TriggerConfig,
    stt: Option<toml::Value>,
    audio: AudioConfig,
    feedback: FeedbackConfig,
    debug: DebugConfig,
}

#[derive(Debug, Deserialize)]
struct NewSttSection {
    active_profile: String,
    profiles: BTreeMap<String, SttProfile>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacySttSection {
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    language: Option<String>,
    timeout_s: Option<f64>,
    credential: Option<String>,
}

fn parse_config(text: &str) -> Result<Config, String> {
    let raw: ConfigFile = toml::from_str(text).map_err(|error| error.to_string())?;
    let stt = match raw.stt {
        Some(value) => parse_stt_section(value)?,
        None => SttSection::default(),
    };
    Ok(Config {
        trigger: raw.trigger,
        stt,
        audio: raw.audio,
        feedback: raw.feedback,
        debug: raw.debug,
    })
}

fn parse_stt_section(value: toml::Value) -> Result<SttSection, String> {
    let table = value
        .as_table()
        .ok_or_else(|| "`stt` must be a table".to_string())?;
    let has_new = NEW_STT_KEYS.iter().any(|key| table.contains_key(*key));
    let has_legacy = LEGACY_STT_KEYS.iter().any(|key| table.contains_key(*key));
    if has_new && has_legacy {
        return Err(
            "the [stt] table mixes profile fields with legacy flat fields; use either \
             [stt] active_profile/profiles or the legacy flat form, not both"
                .to_string(),
        );
    }

    let legacy_profiles = if has_new {
        profiles_missing_adapter(table)
    } else {
        BTreeSet::from(["default".to_string()])
    };

    let mut section = if has_new {
        let parsed: NewSttSection = value
            .try_into()
            .map_err(|error: toml::de::Error| error.to_string())?;
        SttSection {
            active_profile: parsed.active_profile,
            profiles: parsed.profiles,
        }
    } else {
        let legacy: LegacySttSection = value
            .try_into()
            .map_err(|error: toml::de::Error| error.to_string())?;
        let mut profile = SttProfile::default();
        if let Some(provider) = legacy.provider {
            if let Some(adapter) = adapters::find_adapter(&provider) {
                profile.adapter = adapter.id.to_string();
            }
            profile.provider = provider;
        }
        if let Some(base_url) = legacy.base_url {
            profile.base_url = base_url;
        }
        if let Some(model) = legacy.model {
            profile.model = model;
        }
        if let Some(language) = legacy.language {
            profile.language = language;
        }
        if let Some(timeout_s) = legacy.timeout_s {
            profile.timeout_s = timeout_s;
        }
        let default_credential = adapters::find_adapter(&profile.adapter)
            .and_then(|adapter| adapter.default_credential)
            .map(str::to_string)
            .unwrap_or_else(|| profile.adapter.clone());
        profile.credential = legacy.credential.unwrap_or(default_credential);
        SttSection {
            active_profile: "default".to_string(),
            profiles: BTreeMap::from([("default".to_string(), profile)]),
        }
    };

    for (name, profile) in section.profiles.iter_mut() {
        profile.provider = profile.provider.trim().to_string();
        profile.adapter = adapters::canonical_id(profile.adapter.trim()).to_string();
        if legacy_profiles.contains(name) {
            profile.provider = legacy_provider_label(&profile.provider);
        }
    }

    section
        .validate_structure()
        .map_err(|error| error.to_string())?;
    Ok(section)
}

fn profiles_missing_adapter(table: &toml::Table) -> BTreeSet<String> {
    let Some(profiles) = table.get("profiles").and_then(toml::Value::as_table) else {
        return BTreeSet::new();
    };
    profiles
        .iter()
        .filter(|(_, value)| {
            value
                .as_table()
                .is_none_or(|profile| !profile.contains_key("adapter"))
        })
        .map(|(name, _)| name.clone())
        .collect()
}

fn legacy_provider_label(value: &str) -> String {
    adapters::find_adapter(value)
        .and_then(|adapter| adapter.default_provider)
        .map(str::to_string)
        .unwrap_or_else(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_profile(name: &str, language: &str) -> SttProfile {
        SttProfile {
            provider: "OpenRouter".to_string(),
            adapter: "openai_audio_json".to_string(),
            base_url: "https://example.invalid/v1".to_string(),
            model: "test-model".to_string(),
            language: language.to_string(),
            credential: format!("{name}_credential"),
            timeout_s: 10.0,
        }
    }

    #[test]
    fn defaults_have_one_active_json_profile() {
        let config = Config::default();
        assert_eq!(config.trigger.mode, TriggerMode::Hold);
        assert_eq!(config.trigger.key, "F9");
        assert_eq!(config.stt.active_profile, "default");
        assert_eq!(config.stt.profiles.len(), 1);
        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.model, "qwen/qwen3-asr-1.7b");
        assert_eq!(profile.credential, "qwen3_flash");
        assert_eq!(config.audio.silence_threshold_db, -65.0);
        assert_eq!(config.audio.min_speech_ms, 300);
        assert_eq!(config.audio.max_recording_s, 120);
        assert!(!config.debug.save_audio);
        assert!(!config.debug.log_transcripts);
        assert_eq!(config.debug.log_level, LogLevel::Info);
    }

    #[test]
    fn audio_settings_validate_ranges() {
        let mut audio = AudioConfig::default();
        audio.validate().unwrap();

        audio.silence_threshold_db = -101.0;
        assert!(audio.validate().is_err());
        audio.silence_threshold_db = -65.0;
        audio.min_speech_ms = 20;
        assert!(audio.validate().is_err());
        audio.min_speech_ms = 300;
        audio.max_recording_s = 0;
        assert!(audio.validate().is_err());
        audio.max_recording_s = 1;
        audio.min_speech_ms = 2000;
        assert!(audio.validate().is_err());
        audio.min_speech_ms = 300;
        audio.source = "alsa_input.test".to_string();
        audio.validate().unwrap();
    }

    #[test]
    fn parses_debug_log_level() {
        let config = parse_config(
            r#"
            [debug]
            log_level = "debug"
            save_audio = true
            log_transcripts = true
            "#,
        )
        .expect("parse config");
        assert_eq!(config.debug.log_level, LogLevel::Debug);
        assert!(config.debug.save_audio);
        assert!(config.debug.log_transcripts);
    }

    #[test]
    fn migrates_legacy_flat_stt_config() {
        let config = parse_config(
            r#"
            [trigger]
            mode = "toggle"
            key = "f10"

            [stt]
            provider = "qwen3_flash"
            language = "zh"

            [audio]
            max_recording_s = 60

            [debug]
            save_audio = true
            "#,
        )
        .expect("parse config");

        assert_eq!(config.trigger.mode, TriggerMode::Toggle);
        assert_eq!(config.trigger.keysym().unwrap(), Keysym::F10);
        assert_eq!(config.stt.active_profile, "default");
        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.language, "zh");
        assert_eq!(profile.credential, "qwen3_flash");
        assert_eq!(profile.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(config.audio.max_recording_s, 60);
        assert!(config.debug.save_audio);
        assert!(config.feedback.preedit_progress);
    }

    #[test]
    fn migrates_legacy_provider_alias_in_profile_schema() {
        let config = parse_config(
            r#"
            [stt]
            active_profile = "legacy"

            [stt.profiles.legacy]
            provider = "qwen3_flash"
            base_url = "https://example.invalid/legacy"
            model = "model-legacy"
            language = "yue"
            credential = "custom_credential"
            timeout_s = 20.0
            "#,
        )
        .expect("parse config");

        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.base_url, "https://example.invalid/legacy");
        assert_eq!(profile.model, "model-legacy");
        assert_eq!(profile.language, "yue");
        assert_eq!(profile.credential, "custom_credential");
    }

    #[test]
    fn migrates_0_5_openrouter_provider_id_to_display_name() {
        let config = parse_config(
            r#"
            [stt]
            active_profile = "default"

            [stt.profiles.default]
            provider = "openrouter"
            base_url = "https://openrouter.ai/api/v1"
            model = "qwen/qwen3-asr-1.7b"
            language = ""
            credential = "qwen3_flash"
            timeout_s = 30.0
            "#,
        )
        .expect("parse config");

        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.credential, "qwen3_flash");
    }

    #[test]
    fn legacy_flat_config_uses_provider_default_credential() {
        let config = parse_config(
            r#"
            [stt]
            provider = "openrouter"
            "#,
        )
        .expect("parse config");

        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.credential, "qwen3_flash");
    }

    #[test]
    fn parses_profile_schema() {
        let config = parse_config(
            r#"
            [stt]
            active_profile = "yue"

            [stt.profiles.default]
            provider = "OpenRouter"
            adapter = "openrouter"
            base_url = "https://example.invalid/default"
            model = "model-default"
            language = ""
            credential = "shared"
            timeout_s = 30.0

            [stt.profiles.yue]
            provider = "OpenRouter"
            adapter = "openrouter"
            base_url = "https://example.invalid/yue"
            model = "model-yue"
            language = "yue"
            credential = "shared"
            timeout_s = 15.0
            "#,
        )
        .expect("parse config");

        assert_eq!(config.stt.active_profile, "yue");
        assert_eq!(config.stt.profiles.len(), 2);
        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "OpenRouter");
        assert_eq!(profile.adapter, "openai_audio_json");
        assert_eq!(profile.base_url, "https://example.invalid/yue");
        assert_eq!(profile.model, "model-yue");
        assert_eq!(profile.language, "yue");
        assert_eq!(profile.credential, "shared");
    }

    #[test]
    fn preserves_user_provider_label_when_adapter_is_declared() {
        let config = parse_config(
            r#"
            [stt]
            active_profile = "microsoft"

            [stt.profiles.microsoft]
            provider = "Microsoft"
            adapter = "openrouter"
            base_url = "https://example.invalid/microsoft"
            model = "microsoft/mai-transcribe-2.5"
            language = "auto"
            credential = "shared"
            timeout_s = 20.0
            "#,
        )
        .expect("parse config");

        let profile = config.stt.active().unwrap();
        assert_eq!(profile.provider, "Microsoft");
        assert_eq!(profile.adapter, "openai_audio_json");
    }

    #[test]
    fn rejects_mixed_legacy_and_profile_fields() {
        let error = parse_config(
            r#"
            [stt]
            active_profile = "default"
            provider = "qwen3_flash"
            [stt.profiles.default]
            provider = "qwen3_flash"
            base_url = "https://example.invalid"
            model = "model"
            language = ""
            credential = "qwen3_flash"
            timeout_s = 30.0
            "#,
        )
        .unwrap_err();
        assert!(error.contains("mixes"));
    }

    #[test]
    fn rejects_missing_active_profile() {
        let error = parse_config(
            r#"
            [stt]
            active_profile = "missing"
            [stt.profiles.default]
            provider = "qwen3_flash"
            base_url = "https://example.invalid"
            model = "model"
            language = ""
            credential = "qwen3_flash"
            timeout_s = 30.0
            "#,
        )
        .unwrap_err();
        assert!(error.contains("active STT profile"));
    }

    #[test]
    fn profile_operations_manage_active_selection() {
        let mut config = Config::default();
        let cantonese = SttProfile {
            language: "yue".to_string(),
            ..SttProfile::default()
        };
        config.stt.insert_profile("cantonese", cantonese).unwrap();
        assert!(
            config
                .stt
                .insert_profile("cantonese", SttProfile::default())
                .is_err()
        );

        config.stt.set_active("cantonese").unwrap();
        assert!(config.stt.remove_profile("cantonese").is_err());
        config.stt.remove_profile("default").unwrap();
        assert!(!config.stt.profiles.contains_key("default"));
        assert_eq!(config.stt.active().unwrap().language, "yue");
    }

    #[test]
    fn identifiers_are_restricted() {
        assert!(validate_identifier("profile name", "cantonese").is_ok());
        assert!(validate_identifier("profile name", "cantonese-1").is_ok());
        assert!(validate_identifier("profile name", "bad name").is_err());
        assert!(validate_identifier("credential", "").is_err());
        assert!(validate_identifier("credential", "a/b").is_err());
    }

    #[test]
    fn preedit_progress_defaults_true_and_can_be_disabled() {
        assert!(Config::default().feedback.preedit_progress);
        let config = parse_config(
            r#"
            [feedback]
            preedit_progress = false
            "#,
        )
        .expect("parse config");
        assert!(!config.feedback.preedit_progress);
    }

    #[test]
    fn profile_validation_checks_adapter_fields_and_language() {
        let mut profile = complete_profile("test", "yue");
        assert!(profile.validate().is_ok());
        profile.language = "bad language".to_string();
        assert!(profile.validate().is_err());
        profile.language = "yue".to_string();
        profile.adapter = "not-an-adapter".to_string();
        assert!(profile.validate().is_err());
        profile.adapter = "openai_audio_json".to_string();
        profile.provider = "  ".to_string();
        assert!(profile.validate().is_err());
        profile.provider = "Microsoft".to_string();
        assert!(profile.validate().is_ok());
        let mut profile = complete_profile("test", "");
        profile.credential.clear();
        assert!(profile.validate().is_err());
    }

    #[test]
    fn profile_validation_rejects_unrepresentable_timeouts() {
        let mut profile = complete_profile("test", "en");
        for timeout_s in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e308, f64::MIN_POSITIVE] {
            profile.timeout_s = timeout_s;
            assert!(
                profile.validate().is_err(),
                "timeout {timeout_s:?} should be rejected"
            );
        }
        profile.timeout_s = 0.5;
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn profile_validation_requires_https_except_for_loopback_tests() {
        let mut profile = complete_profile("test", "en");
        for url in ["http://example.com/v1", "ftp://example.com/v1", "not-a-url"] {
            profile.base_url = url.to_string();
            assert!(
                profile.validate().is_err(),
                "base URL {url:?} should be rejected"
            );
        }
        for url in [
            "https://example.com/v1",
            "http://localhost:8000/v1",
            "http://127.0.0.1:8000/v1",
            "http://[::1]:8000/v1",
        ] {
            profile.base_url = url.to_string();
            assert!(
                profile.validate().is_ok(),
                "base URL {url:?} should be allowed"
            );
        }
    }

    #[test]
    fn multipart_profile_requires_user_supplied_connection_fields() {
        let adapter = adapters::find_adapter(adapters::OPENAI_AUDIO_MULTIPART_ID).unwrap();
        let mut profile = SttProfile::for_adapter(adapter);
        assert_eq!(profile.adapter, "openai_audio_multipart");
        assert!(profile.provider.is_empty());
        assert!(profile.base_url.is_empty());
        assert!(profile.model.is_empty());
        assert!(profile.credential.is_empty());
        assert!(profile.validate().is_err());

        profile.provider = "Example STT".to_string();
        profile.base_url = "https://api.example.com/v1".to_string();
        profile.model = "transcription-model".to_string();
        profile.credential = "example-stt".to_string();
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn saves_and_loads_profile_schema_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        let cantonese = SttProfile {
            language: "yue".to_string(),
            ..SttProfile::default()
        };
        config.stt.insert_profile("cantonese", cantonese).unwrap();
        config.stt.set_active("cantonese").unwrap();
        config.save_to(&path).unwrap();

        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.stt.active_profile, "cantonese");
        assert_eq!(loaded.stt.profiles.len(), 2);
        assert_eq!(loaded.stt.active().unwrap().language, "yue");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[stt.profiles.cantonese]"));
        assert!(text.contains("provider = \"OpenRouter\""));
        assert!(text.contains("adapter = \"openai_audio_json\""));
    }

    #[test]
    fn missing_file_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(&dir.path().join("missing.toml")).unwrap();
        assert_eq!(config.trigger.key, "F9");
        assert_eq!(config.stt.active_profile, "default");
    }

    #[test]
    fn invalid_toml_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "not = [valid").unwrap();
        assert!(matches!(
            Config::load_from(&path),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn unsupported_trigger_key_is_an_error() {
        let config = TriggerConfig {
            key: "Right Alt".to_string(),
            ..TriggerConfig::default()
        };
        assert!(matches!(
            config.keysym(),
            Err(ConfigError::UnsupportedKey(_))
        ));
    }
}
