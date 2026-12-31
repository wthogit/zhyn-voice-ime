use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const ENGINE_LOG_MAX_BYTES: u64 = 1024 * 1024;
static LOG_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Info as u8);
static LOG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }
}

pub fn set_log_level(level: LogLevel) {
    LOG_LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn log_error(message: impl AsRef<str>) {
    log_at(LogLevel::Error, message.as_ref());
}

pub fn log_info(message: impl AsRef<str>) {
    log_at(LogLevel::Info, message.as_ref());
}

pub fn log_debug(message: impl AsRef<str>) {
    log_at(LogLevel::Debug, message.as_ref());
}

/// Log transcript text when the separate transcript-capture toggle is on.
///
/// Transcript logging is intentionally independent of the event log level.
pub fn log_transcript(message: impl AsRef<str>) {
    write_log(message.as_ref());
}

/// Diagnostics at Info level; kept for existing call sites.
pub fn log_event(message: impl AsRef<str>) {
    log_info(message);
}

fn log_at(level: LogLevel, message: &str) {
    if !level_enabled(level, current_log_level()) {
        return;
    }
    write_log(message);
}

fn level_enabled(message_level: LogLevel, current_level: LogLevel) -> bool {
    message_level <= current_level
}

fn current_log_level() -> LogLevel {
    match LOG_LEVEL.load(Ordering::Relaxed) {
        0 => LogLevel::Error,
        1 => LogLevel::Info,
        _ => LogLevel::Debug,
    }
}

fn write_log(message: &str) {
    eprintln!("[zhyn-voice-ime] {message}");

    let Some(path) = engine_log_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let line = format!("{timestamp:.3} [pid {}] {message}\n", std::process::id());
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = append_rotating(&path, &line, ENGINE_LOG_MAX_BYTES);
}

fn append_rotating(path: &Path, line: &str, max_bytes: u64) -> io::Result<()> {
    if let Ok(metadata) = fs::metadata(path) {
        if metadata.len().saturating_add(line.len() as u64) > max_bytes {
            let _ = fs::rename(path, rotated_path(path));
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut rotated = path.to_path_buf();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "engine.log".to_string());
    rotated.set_file_name(format!("{name}.1"));
    rotated
}

pub fn engine_log_path() -> Option<PathBuf> {
    Some(state_dir()?.join("zhyn-voice-ime").join("engine.log"))
}

pub fn rotated_engine_log_path() -> Option<PathBuf> {
    engine_log_path().map(|path| rotated_path(&path))
}

pub fn debug_artifacts_dir() -> Option<PathBuf> {
    Some(state_dir()?.join("zhyn-voice-ime").join("debug"))
}

/// Remove the current and retained engine log files.
pub fn clear_engine_logs() -> io::Result<()> {
    for path in [engine_log_path(), rotated_engine_log_path()]
        .into_iter()
        .flatten()
    {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub fn debug_audio_files() -> Vec<PathBuf> {
    let Some(dir) = debug_artifacts_dir() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.extension().and_then(|extension| extension.to_str()) == Some("wav")
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

/// Remove optional captured WAV artifacts and return how many were removed.
pub fn clear_debug_audio() -> io::Result<usize> {
    let mut removed = 0;
    for path in debug_audio_files() {
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

fn state_dir() -> Option<PathBuf> {
    let path = match std::env::var_os("XDG_STATE_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => {
            let home = std::env::var_os("HOME")?;
            PathBuf::from(home).join(".local/state")
        }
    };
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn log_levels_parse_and_compare() {
        assert_eq!(LogLevel::parse("ERROR"), Some(LogLevel::Error));
        assert_eq!(LogLevel::parse("info"), Some(LogLevel::Info));
        assert_eq!(LogLevel::parse("debug"), Some(LogLevel::Debug));
        assert_eq!(LogLevel::parse("verbose"), None);
        assert!(level_enabled(LogLevel::Error, LogLevel::Error));
        assert!(!level_enabled(LogLevel::Info, LogLevel::Error));
        assert!(level_enabled(LogLevel::Debug, LogLevel::Debug));
    }

    #[test]
    fn log_rotation_keeps_one_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.log");
        fs::write(&path, "0123456789").unwrap();
        append_rotating(&path, "next", 10).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "next");
        assert_eq!(
            fs::read_to_string(dir.path().join("engine.log.1")).unwrap(),
            "0123456789"
        );
    }
}
