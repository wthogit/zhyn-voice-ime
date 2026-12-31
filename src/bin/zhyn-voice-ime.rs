use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};
use std::process::Command;
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use zhyn_voice_ime::adapters;
use zhyn_voice_ime::audio::list_audio_sources;
use zhyn_voice_ime::config::{Config, SttProfile, TriggerMode, config_path, validate_identifier};
use zhyn_voice_ime::diag::{
    LogLevel, clear_debug_audio, clear_engine_logs, debug_artifacts_dir, debug_audio_files,
    engine_log_path, rotated_engine_log_path,
};
use zhyn_voice_ime::runtime::{AppRuntime, build_provider};
use zhyn_voice_ime::secrets::{self, ApiKeySource, CredentialStore, KeyringStore, SecretError};
use zhyn_voice_ime::test_clip::{self, TEST_CLIP_DESCRIPTION};

const JSON_SCHEMA_VERSION: u32 = 5;

const HELP: &str = "\
zhyn-voice-ime — cloud voice input for GNOME (IBus)

Usage:
  zhyn-voice-ime setup
  zhyn-voice-ime profile list [--json]
  zhyn-voice-ime profile show [NAME]
  zhyn-voice-ime profile test [NAME] [--json]
  zhyn-voice-ime profile add NAME [OPTIONS]
  zhyn-voice-ime profile edit NAME [OPTIONS]
  zhyn-voice-ime profile use NAME
  zhyn-voice-ime profile remove NAME
  zhyn-voice-ime audio sources [--json]
  zhyn-voice-ime credential set ID
  zhyn-voice-ime credential remove ID
  zhyn-voice-ime logs show [--json]
  zhyn-voice-ime logs clear [--audio|--all]
  zhyn-voice-ime settings show [--json]
  zhyn-voice-ime settings set [--trigger-mode hold|toggle] [--trigger-key F1..F12]
                             [--sounds BOOL] [--notifications BOOL]
                             [--preedit-progress BOOL]
                             [--audio-source NAME] [--silence-threshold-db DB]
                             [--min-speech-ms MS] [--max-recording-s SECONDS]
                             [--save-audio BOOL] [--log-transcripts BOOL]
                             [--log-level error|info|debug]
  zhyn-voice-ime doctor
  zhyn-voice-ime version
  zhyn-voice-ime help

Profile options:
  --adapter ID           request adapter (openai_audio_json or openai_audio_multipart)
  --provider NAME        user-chosen name for the serving platform
  --base-url URL         STT API endpoint
  --model MODEL          STT model ID within that platform
  --language CODE        auto, or a language code such as yue
  --credential ID        credential ID in GNOME Keyring
  --timeout-s SECONDS    STT request timeout

Provider is only a display name you choose for the platform serving the model
(for example OpenRouter, Official Qwen, or Microsoft). The request adapter
selects how requests are sent; `openai_audio_json` is the default. The base URL
and model select the actual service. Model is the speech-to-text model
identifier.

Adapters:
  openai_audio_json        OpenAI-style audio transcription using base64 JSON
  openai_audio_multipart   OpenAI-compatible transcription using multipart upload

Base URLs must use https; plain http is allowed only for loopback test endpoints
(localhost, 127.0.0.1, or ::1).

With no profile options, `profile add` and `profile edit` run an interactive
wizard when stdin is a terminal. API tokens are entered through a hidden
prompt or read from stdin; they are never accepted as command-line arguments.

`profile test` sends the built-in English test utterance to the selected profile and
reports the returned transcript. It makes one real STT request that may incur
API usage charges; it does not activate the profile or insert text.

`audio sources` lists non-monitor PulseAudio/PipeWire input devices. Use
`--audio-source default` in `settings set` to return to the system default.

The engine log rotates at 1 MiB and keeps one previous file. `logs show`
reports log/debug-audio locations and sizes; `logs clear` clears the engine
log, while `logs clear --audio` removes captured debug WAVs.

`--json` provides machine-readable output for the Preferences app.
Run `zhyn-voice-ime-settings` for the graphical Preferences window.
";

fn main() {
    if let Err(error) = run() {
        eprintln!("zhyn-voice-ime: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        print!("{HELP}");
        return Ok(());
    };

    match command.as_str() {
        "setup" => {
            require_no_args(&args[1..], "setup")?;
            setup()
        }
        "doctor" => {
            require_no_args(&args[1..], "doctor")?;
            doctor()
        }
        "profile" => profile_command(&args[1..]),
        "audio" => audio_command(&args[1..]),
        "credential" => credential_command(&args[1..]),
        "logs" => logs_command(&args[1..]),
        "settings" => settings_command(&args[1..]),
        "version" | "--version" | "-V" => {
            require_no_args(&args[1..], "version")?;
            println!("zhyn-voice-ime {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{HELP}");
            Ok(())
        }
        other => bail!("unknown command {other:?}; try `zhyn-voice-ime help`"),
    }
}

fn profile_command(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        bail!("usage: zhyn-voice-ime profile <list|show|test|add|edit|use|remove> ...");
    };
    match subcommand.as_str() {
        "list" => profile_list(&args[1..]),
        "show" => profile_show(&args[1..]),
        "test" => profile_test(&args[1..]),
        "add" => profile_add(&args[1..]),
        "edit" => profile_edit(&args[1..]),
        "use" => profile_use(&args[1..]),
        "remove" => profile_remove(&args[1..]),
        other => {
            bail!(
                "unknown profile command {other:?}; try `profile list|show|test|add|edit|use|remove`"
            )
        }
    }
}

fn audio_command(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        bail!("usage: zhyn-voice-ime audio sources [--json]");
    };
    match subcommand.as_str() {
        "sources" => audio_sources(&args[1..]),
        other => bail!("unknown audio command {other:?}; try `audio sources`"),
    }
}

#[derive(Serialize)]
struct AudioSourceJson {
    name: String,
    description: String,
    is_default: bool,
}

#[derive(Serialize)]
struct AudioSourcesJson {
    schema_version: u32,
    configured_source: String,
    default_source: Option<String>,
    sources: Vec<AudioSourceJson>,
}

fn audio_sources(args: &[String]) -> Result<()> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => bail!("usage: zhyn-voice-ime audio sources [--json]"),
    };
    let config = Config::load()?;
    let sources = list_audio_sources()?;
    let default_source = sources
        .iter()
        .find(|source| source.is_default)
        .map(|source| source.name.clone());

    if json {
        let payload = AudioSourcesJson {
            schema_version: JSON_SCHEMA_VERSION,
            configured_source: config.audio.source.clone(),
            default_source,
            sources: sources
                .into_iter()
                .map(|source| AudioSourceJson {
                    name: source.name,
                    description: source.description,
                    is_default: source.is_default,
                })
                .collect(),
        };
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Default audio source: {}",
            default_source.as_deref().unwrap_or("system default")
        );
        println!(
            "Configured source: {}",
            audio_source_label(&config.audio.source)
        );
        if sources.is_empty() {
            println!("Available input devices: none");
        } else {
            println!("Available input devices:");
            for source in sources {
                let marker = if source.is_default { " (default)" } else { "" };
                println!("  {} — {}{}", source.description, source.name, marker);
            }
        }
    }
    Ok(())
}

fn credential_command(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        bail!("usage: zhyn-voice-ime credential <set|remove> ID");
    };
    match subcommand.as_str() {
        "set" => {
            let credential = expect_one_arg(&args[1..], "credential set ID")?;
            credential_set(credential)
        }
        "remove" => {
            let credential = expect_one_arg(&args[1..], "credential remove ID")?;
            credential_remove(credential)
        }
        other => bail!("unknown credential command {other:?}; try `credential set|remove ID`"),
    }
}

#[derive(Serialize)]
struct LogsJson {
    schema_version: u32,
    log_path: Option<String>,
    log_size_bytes: u64,
    rotated_log_path: Option<String>,
    rotated_log_size_bytes: u64,
    debug_audio_dir: Option<String>,
    debug_audio_file_count: usize,
    debug_audio_size_bytes: u64,
    max_log_bytes: u64,
}

fn logs_command(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        bail!("usage: zhyn-voice-ime logs <show|clear> ...");
    };
    match subcommand.as_str() {
        "show" => logs_show(&args[1..]),
        "clear" => logs_clear(&args[1..]),
        other => bail!("unknown logs command {other:?}; try `logs show|clear`"),
    }
}

fn logs_show(args: &[String]) -> Result<()> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => bail!("usage: zhyn-voice-ime logs show [--json]"),
    };
    let log_path = engine_log_path();
    let rotated_log_path = rotated_engine_log_path();
    let debug_audio_dir = debug_artifacts_dir();
    let log_size_bytes = file_size(log_path.as_deref());
    let rotated_log_size_bytes = file_size(rotated_log_path.as_deref());
    let audio_files = debug_audio_files();
    let debug_audio_size_bytes = audio_files
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .sum();

    if json {
        let payload = LogsJson {
            schema_version: JSON_SCHEMA_VERSION,
            log_path: log_path.as_ref().map(|path| path.display().to_string()),
            log_size_bytes,
            rotated_log_path: rotated_log_path
                .as_ref()
                .map(|path| path.display().to_string()),
            rotated_log_size_bytes,
            debug_audio_dir: debug_audio_dir
                .as_ref()
                .map(|path| path.display().to_string()),
            debug_audio_file_count: audio_files.len(),
            debug_audio_size_bytes,
            max_log_bytes: zhyn_voice_ime::diag::ENGINE_LOG_MAX_BYTES,
        };
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Engine log: {} ({} bytes)",
            log_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            log_size_bytes
        );
        println!(
            "Retained log: {} ({} bytes)",
            rotated_log_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            rotated_log_size_bytes
        );
        println!(
            "Debug audio: {} ({} file(s), {} bytes)",
            debug_audio_dir
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "unavailable".to_string()),
            audio_files.len(),
            debug_audio_size_bytes
        );
        println!(
            "Rotation: maximum {} bytes with one retained file",
            zhyn_voice_ime::diag::ENGINE_LOG_MAX_BYTES
        );
    }
    Ok(())
}

fn logs_clear(args: &[String]) -> Result<()> {
    enum Target {
        Logs,
        Audio,
        All,
    }
    let target = match args {
        [] => Target::Logs,
        [flag] if flag == "--audio" => Target::Audio,
        [flag] if flag == "--all" => Target::All,
        _ => bail!("usage: zhyn-voice-ime logs clear [--audio|--all]"),
    };
    match target {
        Target::Logs | Target::All => {
            clear_engine_logs().map_err(|error| anyhow!("could not clear engine logs: {error}"))?;
            println!("Cleared engine logs.");
        }
        Target::Audio => {}
    }
    if matches!(target, Target::Audio | Target::All) {
        let removed =
            clear_debug_audio().map_err(|error| anyhow!("could not clear debug audio: {error}"))?;
        println!("Removed {removed} debug audio file(s).");
    }
    Ok(())
}

fn file_size(path: Option<&std::path::Path>) -> u64 {
    path.and_then(|path| std::fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

fn settings_command(args: &[String]) -> Result<()> {
    let Some(subcommand) = args.first() else {
        bail!("usage: zhyn-voice-ime settings <show|set> ...");
    };
    match subcommand.as_str() {
        "show" => settings_show(&args[1..]),
        "set" => settings_set(&args[1..]),
        other => bail!("unknown settings command {other:?}; try `settings show|set`"),
    }
}

#[derive(Serialize)]
struct FeedbackJson {
    preedit_progress: bool,
    sounds: bool,
    notifications: bool,
}

#[derive(Serialize)]
struct TriggerJson {
    mode: &'static str,
    key: String,
}

#[derive(Serialize)]
struct AudioJson {
    source: String,
    silence_threshold_db: f32,
    min_speech_ms: u64,
    max_recording_s: u64,
}

#[derive(Serialize)]
struct DebugJson {
    save_audio: bool,
    log_transcripts: bool,
    log_level: &'static str,
}

#[derive(Serialize)]
struct SettingsJson {
    schema_version: u32,
    config_path: String,
    config_exists: bool,
    trigger: TriggerJson,
    feedback: FeedbackJson,
    audio: AudioJson,
    debug: DebugJson,
}

fn settings_show(args: &[String]) -> Result<()> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => bail!("usage: zhyn-voice-ime settings show [--json]"),
    };
    let config = Config::load()?;
    let path = config_path();
    if json {
        let payload = SettingsJson {
            schema_version: JSON_SCHEMA_VERSION,
            config_path: path.display().to_string(),
            config_exists: path.exists(),
            trigger: TriggerJson {
                mode: trigger_mode_id(config.trigger.mode),
                key: config.trigger.key.clone(),
            },
            feedback: FeedbackJson {
                preedit_progress: config.feedback.preedit_progress,
                sounds: config.feedback.sounds,
                notifications: config.feedback.notifications,
            },
            audio: AudioJson {
                source: config.audio.source.clone(),
                silence_threshold_db: config.audio.silence_threshold_db,
                min_speech_ms: config.audio.min_speech_ms,
                max_recording_s: config.audio.max_recording_s,
            },
            debug: DebugJson {
                save_audio: config.debug.save_audio,
                log_transcripts: config.debug.log_transcripts,
                log_level: config.debug.log_level.as_str(),
            },
        };
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("Config: {}", path.display());
        println!("trigger_mode = {}", trigger_mode_id(config.trigger.mode));
        println!("trigger_key = {}", config.trigger.key);
        println!("preedit_progress = {}", config.feedback.preedit_progress);
        println!("sounds = {}", config.feedback.sounds);
        println!("notifications = {}", config.feedback.notifications);
        println!(
            "audio_source = {}",
            audio_source_label(&config.audio.source)
        );
        println!(
            "silence_threshold_db = {}",
            config.audio.silence_threshold_db
        );
        println!("min_speech_ms = {}", config.audio.min_speech_ms);
        println!("max_recording_s = {}", config.audio.max_recording_s);
        println!("save_audio = {}", config.debug.save_audio);
        println!("log_transcripts = {}", config.debug.log_transcripts);
        println!("log_level = {}", config.debug.log_level.as_str());
    }
    Ok(())
}

#[derive(Default)]
struct SettingsOverrides {
    trigger_mode: Option<TriggerMode>,
    trigger_key: Option<String>,
    sounds: Option<bool>,
    notifications: Option<bool>,
    preedit_progress: Option<bool>,
    audio_source: Option<String>,
    silence_threshold_db: Option<f32>,
    min_speech_ms: Option<u64>,
    max_recording_s: Option<u64>,
    save_audio: Option<bool>,
    log_transcripts: Option<bool>,
    log_level: Option<LogLevel>,
}

impl SettingsOverrides {
    fn is_empty(&self) -> bool {
        self.trigger_mode.is_none()
            && self.trigger_key.is_none()
            && self.sounds.is_none()
            && self.notifications.is_none()
            && self.preedit_progress.is_none()
            && self.audio_source.is_none()
            && self.silence_threshold_db.is_none()
            && self.min_speech_ms.is_none()
            && self.max_recording_s.is_none()
            && self.save_audio.is_none()
            && self.log_transcripts.is_none()
            && self.log_level.is_none()
    }

    fn parse(args: &[String]) -> Result<Self> {
        let mut overrides = Self::default();
        let mut index = 0;
        while index < args.len() {
            let flag = args[index].as_str();
            let value = args
                .get(index + 1)
                .ok_or_else(|| anyhow!("missing value for {flag}"))?;
            match flag {
                "--trigger-mode" => overrides.trigger_mode = Some(parse_trigger_mode(value)?),
                "--trigger-key" => overrides.trigger_key = Some(value.trim().to_ascii_uppercase()),
                "--sounds" => overrides.sounds = Some(parse_bool_option(value)?),
                "--notifications" => overrides.notifications = Some(parse_bool_option(value)?),
                "--preedit-progress" => {
                    overrides.preedit_progress = Some(parse_bool_option(value)?)
                }
                "--audio-source" => overrides.audio_source = Some(value.trim().to_string()),
                "--silence-threshold-db" => {
                    overrides.silence_threshold_db = Some(parse_f32_option(value)?)
                }
                "--min-speech-ms" => overrides.min_speech_ms = Some(parse_u64_option(value)?),
                "--max-recording-s" => overrides.max_recording_s = Some(parse_u64_option(value)?),
                "--save-audio" => overrides.save_audio = Some(parse_bool_option(value)?),
                "--log-transcripts" => overrides.log_transcripts = Some(parse_bool_option(value)?),
                "--log-level" => overrides.log_level = Some(parse_log_level(value)?),
                other => bail!("unknown settings option {other:?}; try `zhyn-voice-ime help`"),
            }
            index += 2;
        }
        Ok(overrides)
    }
}

fn parse_trigger_mode(value: &str) -> Result<TriggerMode> {
    match value.to_ascii_lowercase().as_str() {
        "hold" => Ok(TriggerMode::Hold),
        "toggle" => Ok(TriggerMode::Toggle),
        _ => bail!("invalid trigger mode {value:?}; use hold or toggle"),
    }
}

fn parse_bool_option(value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        _ => bail!("invalid boolean value {value:?}; use true or false"),
    }
}

fn parse_f32_option(value: &str) -> Result<f32> {
    value
        .parse()
        .map_err(|_| anyhow!("invalid number {value:?}"))
}

fn parse_u64_option(value: &str) -> Result<u64> {
    value
        .parse()
        .map_err(|_| anyhow!("invalid integer {value:?}"))
}

fn parse_log_level(value: &str) -> Result<LogLevel> {
    LogLevel::parse(value)
        .ok_or_else(|| anyhow!("invalid log level {value:?}; use error, info, or debug"))
}

fn audio_source_label(source: &str) -> &str {
    if source.trim().is_empty() {
        "system default"
    } else {
        source.trim()
    }
}

fn settings_set(args: &[String]) -> Result<()> {
    let overrides = SettingsOverrides::parse(args)?;
    if overrides.is_empty() {
        bail!(
            "usage: zhyn-voice-ime settings set \
             [--trigger-mode hold|toggle] [--trigger-key F1..F12] \
             [--sounds BOOL] [--notifications BOOL] [--preedit-progress BOOL] \
             [--audio-source NAME] [--silence-threshold-db DB] \
             [--min-speech-ms MS] [--max-recording-s SECONDS] \
             [--save-audio BOOL] [--log-transcripts BOOL] \
             [--log-level error|info|debug]"
        );
    }
    let mut config = Config::load()?;
    if let Some(trigger_mode) = overrides.trigger_mode {
        config.trigger.mode = trigger_mode;
    }
    if let Some(trigger_key) = overrides.trigger_key {
        config.trigger.key = trigger_key;
        config.trigger.keysym()?;
    }
    if let Some(sounds) = overrides.sounds {
        config.feedback.sounds = sounds;
    }
    if let Some(notifications) = overrides.notifications {
        config.feedback.notifications = notifications;
    }
    if let Some(preedit_progress) = overrides.preedit_progress {
        config.feedback.preedit_progress = preedit_progress;
    }
    if let Some(source) = overrides.audio_source {
        config.audio.source = if source.trim().is_empty() || source.eq_ignore_ascii_case("default")
        {
            String::new()
        } else {
            source
        };
    }
    if let Some(threshold) = overrides.silence_threshold_db {
        config.audio.silence_threshold_db = threshold;
    }
    if let Some(min_speech_ms) = overrides.min_speech_ms {
        config.audio.min_speech_ms = min_speech_ms;
    }
    if let Some(max_recording_s) = overrides.max_recording_s {
        config.audio.max_recording_s = max_recording_s;
    }
    if let Some(save_audio) = overrides.save_audio {
        config.debug.save_audio = save_audio;
    }
    if let Some(log_transcripts) = overrides.log_transcripts {
        config.debug.log_transcripts = log_transcripts;
    }
    if let Some(log_level) = overrides.log_level {
        config.debug.log_level = log_level;
    }
    config.audio.validate()?;
    config.save()?;
    println!("Settings updated.");
    print_restart_hint();
    Ok(())
}

fn setup() -> Result<()> {
    let config = Config::load()?;
    let profile = config.stt.active()?.clone();
    profile.validate()?;
    let path = config_path();
    config.save()?;

    println!("Config: {}", path.display());
    println!("Active profile: {}", config.stt.active_profile);
    println!("Provider: {}", profile.provider);
    println!("Adapter: {}", profile.adapter);
    println!("Credential: {}", profile.credential);
    let key = read_api_key(&profile.credential)?;
    let store = KeyringStore;
    secrets::set_credential(&store, &profile.credential, &key)?;
    println!(
        "Stored the API token for credential {:?} in GNOME Keyring.",
        profile.credential
    );
    if secrets::environment_override() {
        println!("Note: ZHYN_VOICE_API_KEY is set and overrides the stored token at runtime.");
    }
    println!();
    print_restart_hint();
    println!();
    println!("Then switch to Zhyn Voice and hold F9 to dictate.");
    Ok(())
}

fn doctor() -> Result<()> {
    let path = config_path();
    println!("Version: {}", env!("CARGO_PKG_VERSION"));
    println!("Config:  {}", path.display());
    println!(
        "Log:     {}",
        engine_log_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "unavailable".to_string())
    );

    let runtime = AppRuntime::load();
    let config = &runtime.config;
    println!("Active profile: {}", config.stt.active_profile);
    println!("Trigger: {:?} {}", runtime.trigger_mode, config.trigger.key);
    println!("Audio source: {}", audio_source_label(&config.audio.source));
    println!("Log level: {}", config.debug.log_level.as_str());
    match config.stt.active() {
        Ok(profile) => {
            println!("Provider: {}", profile.provider);
            println!("Adapter: {}", profile.adapter);
            println!("Base URL: {}", profile.base_url);
            println!("Model: {}", profile.model);
            println!("Language: {}", language_label(profile));
            println!("Credential: {}", profile.credential);
            let source = secrets::api_key_source(&KeyringStore, &profile.credential);
            println!("API key: {}", api_key_source_label(source));
        }
        Err(error) => println!("STT profile: ERROR: {error}"),
    }
    if let Some(error) = &runtime.startup_error {
        println!("Runtime: ERROR: {error}");
    } else {
        println!("Runtime: ready");
    }

    match Command::new("ibus").arg("list-engine").output() {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if stdout.lines().any(|line| line.contains("zhyn-voice")) {
                println!("IBus engine: zhyn-voice is registered");
            } else {
                println!("IBus engine: zhyn-voice is NOT registered");
            }
        }
        Ok(output) => println!(
            "IBus check failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) => println!("IBus check unavailable: {error}"),
    }
    Ok(())
}

#[derive(Serialize)]
struct ProfileJson {
    name: String,
    active: bool,
    provider: String,
    adapter: String,
    base_url: String,
    model: String,
    language: String,
    credential: String,
    credential_source: &'static str,
    timeout_s: f64,
}

#[derive(Serialize)]
struct AdapterJson {
    id: &'static str,
    label: &'static str,
    default_provider: Option<&'static str>,
    default_base_url: Option<&'static str>,
    default_model: Option<&'static str>,
    default_credential: Option<&'static str>,
    requires_credential: bool,
    language_support: String,
}

#[derive(Serialize)]
struct CredentialJson {
    id: String,
    stored: bool,
    users: Vec<String>,
}

#[derive(Serialize)]
struct ProfileListJson {
    schema_version: u32,
    config_path: String,
    config_exists: bool,
    environment_override: bool,
    active_profile: String,
    profiles: Vec<ProfileJson>,
    adapters: Vec<AdapterJson>,
    credentials: Vec<CredentialJson>,
}

fn profile_list(args: &[String]) -> Result<()> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => bail!("usage: zhyn-voice-ime profile list [--json]"),
    };
    let config = Config::load()?;
    if json {
        return print_profile_list_json(&config);
    }
    let path = config_path();
    let suffix = if path.exists() {
        ""
    } else {
        " (not present; defaults in use)"
    };
    println!("Config: {}{}", path.display(), suffix);
    println!("Active profile: {}", config.stt.active_profile);
    println!();

    for (name, profile) in &config.stt.profiles {
        let marker = if name == &config.stt.active_profile {
            "*"
        } else {
            " "
        };
        println!(
            "{marker} {name}  provider={:?}  adapter={}  model={}  language={}  credential={}  timeout={}s",
            profile.provider,
            profile.adapter,
            profile.model,
            language_label(profile),
            profile.credential,
            profile.timeout_s
        );
        println!("    endpoint: {}", profile.base_url);
    }
    Ok(())
}

fn print_profile_list_json(config: &Config) -> Result<()> {
    let path = config_path();
    let environment_override = secrets::environment_override();
    let stored_credentials: BTreeSet<String> = secrets::list_credentials(&KeyringStore)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let profiles = config
        .stt
        .profiles
        .iter()
        .map(|(name, profile)| ProfileJson {
            name: name.clone(),
            active: name == &config.stt.active_profile,
            provider: profile.provider.clone(),
            adapter: profile.adapter.clone(),
            base_url: profile.base_url.clone(),
            model: profile.model.clone(),
            language: language_label(profile),
            credential: profile.credential.clone(),
            credential_source: if environment_override {
                "environment"
            } else if stored_credentials.contains(&profile.credential) {
                "keyring"
            } else {
                "missing"
            },
            timeout_s: profile.timeout_s,
        })
        .collect();
    let adapters = adapters::ADAPTERS
        .iter()
        .map(|adapter| AdapterJson {
            id: adapter.id,
            label: adapter.label,
            default_provider: adapter.default_provider,
            default_base_url: adapter.default_base_url,
            default_model: adapter.default_model,
            default_credential: adapter.default_credential,
            requires_credential: adapter.requires_credential,
            language_support: language_support_id(adapter.language_support),
        })
        .collect();
    let mut credential_ids = stored_credentials.clone();
    for profile in config.stt.profiles.values() {
        if !profile.credential.is_empty() {
            credential_ids.insert(profile.credential.clone());
        }
    }
    let credentials = credential_ids
        .iter()
        .map(|credential| CredentialJson {
            id: credential.clone(),
            stored: stored_credentials.contains(credential),
            users: config
                .stt
                .credential_users(credential)
                .into_iter()
                .map(str::to_string)
                .collect(),
        })
        .collect();
    let payload = ProfileListJson {
        schema_version: JSON_SCHEMA_VERSION,
        config_path: path.display().to_string(),
        config_exists: path.exists(),
        environment_override,
        active_profile: config.stt.active_profile.clone(),
        profiles,
        adapters,
        credentials,
    };
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

fn profile_show(args: &[String]) -> Result<()> {
    if args.len() > 1 {
        bail!("usage: zhyn-voice-ime profile show [NAME]");
    }
    let config = Config::load()?;
    let name = match args.first() {
        Some(name) => name.as_str(),
        None => config.stt.active_profile.as_str(),
    };
    let profile = config.stt.get(name)?;
    let active = name == config.stt.active_profile;
    println!(
        "Profile: {} ({})",
        name,
        if active { "active" } else { "inactive" }
    );
    println!("Provider: {}", profile.provider);
    println!("Adapter: {}", profile.adapter);
    println!("Base URL: {}", profile.base_url);
    println!("Model: {}", profile.model);
    println!("Language: {}", language_label(profile));
    println!("Timeout: {}s", profile.timeout_s);
    let source = secrets::api_key_source(&KeyringStore, &profile.credential);
    println!(
        "Credential: {} (API key: {})",
        profile.credential,
        api_key_source_label(source)
    );
    Ok(())
}

#[derive(Serialize)]
struct ProfileTestJson {
    schema_version: u32,
    profile: String,
    provider: String,
    adapter: String,
    model: String,
    language: String,
    credential: String,
    api_key_source: &'static str,
    elapsed_ms: u64,
    transcript: String,
}

fn profile_test(args: &[String]) -> Result<()> {
    let mut json = false;
    let mut name: Option<&str> = None;
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            bail!("unknown profile test option {arg:?}");
        } else if name.is_none() {
            name = Some(arg.as_str());
        } else {
            bail!("usage: zhyn-voice-ime profile test [NAME] [--json]");
        }
    }

    let config = Config::load()?;
    let name = name.unwrap_or(config.stt.active_profile.as_str());
    validate_identifier("profile name", name)?;
    let profile = config.stt.get(name)?.clone();
    profile.validate()?;

    let api_key_source = secrets::api_key_source(&KeyringStore, &profile.credential);
    let provider = build_provider(&profile).map_err(|error| anyhow!(error))?;
    let clip = test_clip::load_test_clip()?;
    let language = language_label(&profile);

    if !json {
        println!("Testing profile {name:?}.");
        println!("Provider: {}", profile.provider);
        println!("Adapter: {}", profile.adapter);
        println!("Base URL: {}", profile.base_url);
        println!("Model: {}", profile.model);
        println!("Language: {language}");
        println!("Credential: {}", profile.credential);
        println!("API key: {}", api_key_source_label(api_key_source));
        println!("Test audio: {TEST_CLIP_DESCRIPTION}");
        println!("Sending one test transcription request; API usage charges may apply...");
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| anyhow!("could not start test runtime: {error}"))?;
    let started = Instant::now();
    let transcript = runtime
        .block_on(provider.transcribe(&clip))
        .map_err(|error| anyhow!("profile test failed: {error}"))?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if transcript.trim().is_empty() {
        bail!(
            "profile test reached the provider but returned an empty transcript; \
             check the model, language, and test audio"
        );
    }

    if json {
        let payload = ProfileTestJson {
            schema_version: JSON_SCHEMA_VERSION,
            profile: name.to_string(),
            provider: profile.provider,
            adapter: profile.adapter,
            model: profile.model,
            language,
            credential: profile.credential,
            api_key_source: api_key_source_id(api_key_source),
            elapsed_ms,
            transcript,
        };
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("PASS: request completed in {elapsed_ms} ms");
        println!("Transcript: {transcript}");
    }
    Ok(())
}

fn profile_add(args: &[String]) -> Result<()> {
    let (name, options) = parse_profile_spec(args, "profile add NAME [OPTIONS]")?;
    let mut config = Config::load()?;
    if config.stt.profiles.contains_key(&name) {
        bail!("profile {name:?} already exists");
    }

    let interactive = io::stdin().is_terminal() && options.is_empty();
    let profile = if interactive {
        prompt_profile(SttProfile::default(), true)?
    } else {
        let mut profile = if let Some(adapter_id) = options.adapter.as_deref() {
            let adapter = adapters::find_adapter(adapter_id).ok_or_else(|| {
                anyhow!(
                    "unsupported STT adapter {adapter_id:?}; supported adapters: {}",
                    adapters::ADAPTERS
                        .iter()
                        .map(|adapter| adapter.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            SttProfile::for_adapter(adapter)
        } else {
            SttProfile::default()
        };
        options.apply_to(&mut profile)?;
        profile
    };
    config.stt.insert_profile(&name, profile.clone())?;
    config.save()?;
    println!("Added profile {name:?}.");
    maybe_prompt_for_token(&profile, interactive)?;
    println!();
    println!("To activate it: zhyn-voice-ime profile use {name}");
    Ok(())
}

fn profile_edit(args: &[String]) -> Result<()> {
    let (name, options) = parse_profile_spec(args, "profile edit NAME [OPTIONS]")?;
    let mut config = Config::load()?;
    let current = config.stt.get(&name)?.clone();
    let previous_adapter = current.adapter.clone();
    let interactive = io::stdin().is_terminal() && options.is_empty();

    let updated = if interactive {
        prompt_profile(current, false)?
    } else {
        let mut updated = current;
        options.apply_to(&mut updated)?;
        if updated.adapter != previous_adapter {
            println!("Adapter changed; review Base URL, Model ID, and API token.");
        }
        updated
    };
    updated.validate()?;
    config.stt.profiles.insert(name.clone(), updated.clone());
    config.save()?;
    println!("Updated profile {name:?}.");
    maybe_prompt_for_token(&updated, interactive)?;
    if config.stt.active_profile == name {
        print_restart_hint();
    }
    Ok(())
}

fn profile_use(args: &[String]) -> Result<()> {
    let name = expect_one_arg(args, "profile use NAME")?;
    validate_identifier("profile name", name)?;
    let mut config = Config::load()?;
    config.stt.get(name)?.validate()?;
    config.stt.set_active(name)?;
    config.save()?;
    println!("Active profile is now {name:?}.");
    print_restart_hint();
    Ok(())
}

fn profile_remove(args: &[String]) -> Result<()> {
    let name = expect_one_arg(args, "profile remove NAME")?;
    let mut config = Config::load()?;
    config.stt.remove_profile(name)?;
    config.save()?;
    println!("Removed profile {name:?}.");
    println!("Its credential, if any, remains in GNOME Keyring.");
    Ok(())
}

fn credential_set(credential: &str) -> Result<()> {
    validate_identifier("credential", credential)?;
    let token = read_secret(&format!("API token for credential {credential:?}: "))?;
    if token.trim().is_empty() {
        bail!("API token must not be empty");
    }
    let store = KeyringStore;
    secrets::set_credential(&store, credential, &token)?;
    println!("Stored API token for credential {credential:?} in GNOME Keyring.");
    if secrets::environment_override() {
        println!("Note: ZHYN_VOICE_API_KEY is set and overrides the stored token at runtime.");
    }
    print_restart_hint();
    Ok(())
}

fn credential_remove(credential: &str) -> Result<()> {
    validate_identifier("credential", credential)?;
    let config = Config::load()?;
    let users = config.stt.credential_users(credential);
    if !users.is_empty() {
        bail!(
            "credential {credential:?} is still referenced by {}; change or remove those profiles first",
            users
                .iter()
                .map(|name| format!("{name:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let store = KeyringStore;
    secrets::delete_credential(&store, credential)?;
    println!("Removed credential {credential:?} from GNOME Keyring (if present).");
    if secrets::environment_override() {
        println!("Note: ZHYN_VOICE_API_KEY still provides an API key at runtime.");
    }
    Ok(())
}

fn parse_profile_spec(args: &[String], usage: &str) -> Result<(String, ProfileOverrides)> {
    let Some(name) = args.first() else {
        bail!("usage: zhyn-voice-ime {usage}");
    };
    if name.starts_with('-') {
        bail!("profile name must be given before options; usage: zhyn-voice-ime {usage}");
    }
    validate_identifier("profile name", name)?;
    let options = ProfileOverrides::parse(&args[1..])?;
    Ok((name.clone(), options))
}

fn expect_one_arg<'a>(args: &'a [String], usage: &str) -> Result<&'a str> {
    if args.len() != 1 {
        bail!("usage: zhyn-voice-ime {usage}");
    }
    Ok(args[0].as_str())
}

fn require_no_args(args: &[String], command: &str) -> Result<()> {
    if let Some(extra) = args.first() {
        bail!("`{command}` does not accept arguments (got {extra:?})");
    }
    Ok(())
}

#[derive(Default)]
struct ProfileOverrides {
    adapter: Option<String>,
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    language: Option<String>,
    credential: Option<String>,
    timeout_s: Option<f64>,
}

impl ProfileOverrides {
    fn is_empty(&self) -> bool {
        self.adapter.is_none()
            && self.provider.is_none()
            && self.base_url.is_none()
            && self.model.is_none()
            && self.language.is_none()
            && self.credential.is_none()
            && self.timeout_s.is_none()
    }

    fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let mut index = 0;
        while index < args.len() {
            let flag = args[index].as_str();
            let value = args
                .get(index + 1)
                .ok_or_else(|| anyhow!("missing value for {flag}"))?;
            match flag {
                "--adapter" => options.adapter = Some(value.trim().to_string()),
                "--provider" => options.provider = Some(value.trim().to_string()),
                "--base-url" => options.base_url = Some(value.trim().to_string()),
                "--model" => options.model = Some(value.trim().to_string()),
                "--language" => options.language = Some(value.trim().to_string()),
                "--credential" => options.credential = Some(value.trim().to_string()),
                "--timeout-s" | "--timeout" => {
                    options.timeout_s = Some(
                        value
                            .parse()
                            .map_err(|_| anyhow!("invalid timeout value {value:?}"))?,
                    );
                }
                "--token" | "--api-key" => {
                    bail!(
                        "API tokens are not accepted as command-line arguments; \
                         use `zhyn-voice-ime credential set ID`"
                    )
                }
                other => bail!("unknown profile option {other:?}; try `zhyn-voice-ime help`"),
            }
            index += 2;
        }
        Ok(options)
    }

    fn apply_to(&self, profile: &mut SttProfile) -> Result<()> {
        if let Some(adapter_id) = &self.adapter {
            let adapter = adapters::find_adapter(adapter_id).ok_or_else(|| {
                anyhow!(
                    "unsupported STT adapter {adapter_id:?}; supported adapters: {}",
                    adapters::ADAPTERS
                        .iter()
                        .map(|adapter| adapter.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            profile.adapter = adapter.id.to_string();
        }
        if let Some(provider) = &self.provider {
            profile.provider = provider.trim().to_string();
        }
        if let Some(base_url) = &self.base_url {
            profile.base_url = base_url.clone();
        }
        if let Some(model) = &self.model {
            profile.model = model.clone();
        }
        if let Some(language) = &self.language {
            profile.language = adapters::normalize_language(language);
        }
        if let Some(credential) = &self.credential {
            profile.credential = credential.clone();
        }
        if let Some(timeout_s) = self.timeout_s {
            profile.timeout_s = timeout_s;
        }
        Ok(())
    }
}

fn prompt_adapter(default_id: &str) -> Result<String> {
    println!("Supported adapters:");
    for adapter in adapters::ADAPTERS {
        println!("  {} — {}", adapter.id, adapter.label);
    }
    let value = prompt_value("Adapter", default_id)?;
    let adapter = adapters::find_adapter(&value).ok_or_else(|| {
        anyhow!(
            "unsupported STT adapter {value:?}; supported adapters: {}",
            adapters::ADAPTERS
                .iter()
                .map(|adapter| adapter.id)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    Ok(adapter.id.to_string())
}

fn prompt_profile(mut profile: SttProfile, new_profile: bool) -> Result<SttProfile> {
    let previous_adapter = profile.adapter.clone();
    let adapter_id = prompt_adapter(&previous_adapter)?;
    if new_profile {
        let adapter = adapters::find_adapter(&adapter_id).expect("adapter was validated");
        profile = SttProfile::for_adapter(adapter);
    } else {
        if adapter_id != previous_adapter {
            println!("Adapter changed; review Base URL, Model ID, and API token.");
        }
        profile.adapter = adapter_id;
    }

    let provider_input = prompt_value("Provider name", &profile.provider)?;
    profile.provider = provider_input.trim().to_string();

    profile.base_url = prompt_value("Base URL", &profile.base_url)?;
    profile.model = prompt_value("Model", &profile.model)?;
    let language_default = language_label(&profile);
    let language = prompt_value("Language (auto or code)", &language_default)?;
    profile.language = adapters::normalize_language(&language);
    profile.credential = prompt_value("Credential ID", &profile.credential)?;
    let timeout_default = profile.timeout_s.to_string();
    let timeout = prompt_value("Timeout in seconds", &timeout_default)?;
    profile.timeout_s = timeout
        .parse()
        .map_err(|_| anyhow!("invalid timeout value {timeout:?}"))?;
    profile.validate()?;
    Ok(profile)
}

fn prompt_value(label: &str, default: &str) -> Result<String> {
    print!("{label} [{default}]: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(if line.trim().is_empty() {
        default.to_string()
    } else {
        line.trim().to_string()
    })
}

fn read_secret(label: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        Ok(rpassword::prompt_password(label)?.trim().to_string())
    } else {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        Ok(line.trim().to_string())
    }
}

fn read_api_key(credential: &str) -> Result<String> {
    let key = read_secret(&format!("API token for credential {credential:?}: "))?;
    if key.is_empty() {
        bail!("API token must not be empty");
    }
    Ok(key)
}

fn maybe_prompt_for_token(profile: &SttProfile, interactive: bool) -> Result<()> {
    if profile.credential.trim().is_empty() {
        return Ok(());
    }
    if !interactive {
        println!(
            "If this credential has no token yet, store one with: \
             zhyn-voice-ime credential set {}",
            profile.credential
        );
        return Ok(());
    }
    if secrets::environment_override() {
        println!("Using the API key from ZHYN_VOICE_API_KEY; no token prompt needed.");
        return Ok(());
    }

    let store = KeyringStore;
    match store.get(&profile.credential) {
        Ok(_) => println!(
            "Credential {:?} already has a stored API token.",
            profile.credential
        ),
        Err(SecretError::NotFound(_)) => {
            let token = read_secret(&format!(
                "API token for credential {:?} (leave empty to skip): ",
                profile.credential
            ))?;
            if token.is_empty() {
                println!(
                    "No token stored. Set it later with: \
                     zhyn-voice-ime credential set {}",
                    profile.credential
                );
            } else {
                secrets::set_credential(&store, &profile.credential, &token)?;
                println!(
                    "Stored API token for credential {:?} in GNOME Keyring.",
                    profile.credential
                );
            }
        }
        Err(error) => {
            eprintln!(
                "warning: could not check credential {:?}: {error}",
                profile.credential
            );
            eprintln!(
                "Store it later with: zhyn-voice-ime credential set {}",
                profile.credential
            );
        }
    }
    Ok(())
}

fn print_restart_hint() {
    println!("Restart IBus so the engine reloads its runtime:");
    println!("  ibus restart");
}

fn language_label(profile: &SttProfile) -> String {
    let language = profile.normalized_language();
    if language.is_empty() {
        "auto".to_string()
    } else {
        language
    }
}

fn api_key_source_label(source: ApiKeySource) -> &'static str {
    match source {
        ApiKeySource::Environment => "environment override (ZHYN_VOICE_API_KEY)",
        ApiKeySource::Keyring => "stored in GNOME Keyring",
        ApiKeySource::Missing => "missing",
    }
}

fn api_key_source_id(source: ApiKeySource) -> &'static str {
    match source {
        ApiKeySource::Environment => "environment",
        ApiKeySource::Keyring => "keyring",
        ApiKeySource::Missing => "missing",
    }
}

fn language_support_id(support: adapters::LanguageSupport) -> String {
    match support {
        adapters::LanguageSupport::AutoOrHint => "auto_or_hint".to_string(),
        adapters::LanguageSupport::Fixed(language) => format!("fixed:{language}"),
    }
}

fn trigger_mode_id(mode: TriggerMode) -> &'static str {
    match mode {
        TriggerMode::Hold => "hold",
        TriggerMode::Toggle => "toggle",
    }
}
