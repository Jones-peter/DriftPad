//! Minimal structured logging: levels, stderr + size-rotated file sink.
//!
//! Deliberately dependency-free (no tracing/log crate): one global logger,
//! lines formatted as `unix_ms LEVEL target message`, level from the
//! `DRIFTPAD_LOG` environment variable (`error|warn|info|debug|trace`,
//! default `info`). The file sink rotates by size, keeping `keep` backups
//! (`driftpad.log`, `driftpad.log.1`, ...). Never call this per input
//! event — the hot path stays log-free (see ARCHITECTURE.md).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Log severity, most to least severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Failures that need user attention.
    Error,
    /// Degraded but recoverable conditions.
    Warn,
    /// Normal lifecycle events (startup, connect, disconnect).
    Info,
    /// Diagnostics for support.
    Debug,
    /// Verbose tracing (never per input event).
    Trace,
}

impl LogLevel {
    /// Parses `error|warn|warning|info|debug|trace` (case-insensitive).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    /// Uppercase label used in log lines.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }

    /// Level from `DRIFTPAD_LOG`, defaulting to [`LogLevel::Info`].
    #[must_use]
    pub fn from_env() -> Self {
        std::env::var("DRIFTPAD_LOG")
            .ok()
            .and_then(|v| Self::parse(&v))
            .unwrap_or(Self::Info)
    }
}

/// Default rotation threshold: 5 MiB per file.
pub const DEFAULT_MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
/// Default number of rotated backups kept (`driftpad.log.1` ..= `.4`).
pub const DEFAULT_KEEP_ROTATED: usize = 4;

/// Size-rotating append-only file sink.
#[derive(Debug)]
pub struct RotatingFileSink {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    current_bytes: u64,
}

impl RotatingFileSink {
    /// Opens (creating parent dirs) a sink at `path`.
    ///
    /// # Errors
    /// Returns `io::Error` if the directory or file cannot be created.
    pub fn open(path: PathBuf, max_bytes: u64, keep: usize) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let current_bytes = fs::metadata(&path).map_or(0, |m| m.len());
        OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            max_bytes: max_bytes.max(1),
            keep,
            current_bytes,
        })
    }

    /// Path of the active log file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn rotated_path(&self, index: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{index}"));
        PathBuf::from(name)
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        if self.keep == 0 {
            let _ = fs::remove_file(&self.path);
        } else {
            let _ = fs::remove_file(self.rotated_path(self.keep));
            for index in (1..self.keep).rev() {
                let _ = fs::rename(self.rotated_path(index), self.rotated_path(index + 1));
            }
            let _ = fs::rename(&self.path, self.rotated_path(1));
        }
        self.current_bytes = 0;
        Ok(())
    }

    /// Appends one line, rotating first if it would exceed the size cap.
    ///
    /// # Errors
    /// Returns `io::Error` if writing fails.
    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let needed = line.len() as u64 + 1;
        if self.current_bytes > 0 && self.current_bytes + needed > self.max_bytes {
            self.rotate()?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        self.current_bytes += needed;
        Ok(())
    }
}

#[derive(Debug)]
struct Logger {
    level: LogLevel,
    sink: Option<Mutex<RotatingFileSink>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Initialises the global logger once. Later calls are ignored.
///
/// `log_file` is typically `<data_dir>/logs/driftpad.log`; pass `None`
/// for stderr-only. Returns `true` if this call installed the logger.
pub fn init_logging(level: LogLevel, log_file: Option<PathBuf>) -> bool {
    let sink = log_file.and_then(|path| {
        RotatingFileSink::open(path, DEFAULT_MAX_LOG_BYTES, DEFAULT_KEEP_ROTATED)
            .ok()
            .map(Mutex::new)
    });
    LOGGER.set(Logger { level, sink }).is_ok()
}

/// Convenience: level from `DRIFTPAD_LOG`, file at `<data_dir>/logs/driftpad.log`.
pub fn init_logging_for_data_dir(data_dir: &Path) -> bool {
    init_logging(
        LogLevel::from_env(),
        Some(data_dir.join("logs").join("driftpad.log")),
    )
}

/// Formats one structured log line: `unix_ms LEVEL target message`.
#[must_use]
pub fn format_line(level: LogLevel, target: &str, message: &str) -> String {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    // Keep one event per physical line so the file stays grep/parse friendly.
    let message = message.replace(['\n', '\r'], " ");
    format!("{unix_ms} {} {target} {message}", level.label())
}

/// Emits a log line if `level` passes the configured filter.
///
/// Before [`init_logging`], only `error`/`warn` go to stderr so early
/// failures are never silently swallowed.
pub fn log_line(level: LogLevel, target: &str, message: &str) {
    match LOGGER.get() {
        Some(logger) => {
            if level > logger.level {
                return;
            }
            let line = format_line(level, target, message);
            eprintln!("{line}");
            if let Some(sink) = &logger.sink
                && let Ok(mut guard) = sink.lock()
            {
                let _ = guard.write_line(&line);
            }
        }
        None => {
            if level <= LogLevel::Warn {
                eprintln!("{}", format_line(level, target, message));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{LogLevel, RotatingFileSink, format_line};

    #[test]
    fn level_parse_and_ordering() {
        assert_eq!(LogLevel::parse("WARN"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse(" warning "), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse("bogus"), None);
        assert!(LogLevel::Error < LogLevel::Info);
        assert!(LogLevel::Trace > LogLevel::Debug);
    }

    #[test]
    fn format_line_is_single_line_and_labelled() {
        let line = format_line(LogLevel::Warn, "daemon", "bind failed\nretrying");
        assert!(line.contains(" WARN daemon bind failed retrying"));
        assert!(!line.contains('\n'));
    }

    #[test]
    fn rotating_sink_keeps_n_backups_and_caps_size() {
        let dir = std::env::temp_dir().join(format!("driftpad-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("driftpad.log");
        let mut sink = RotatingFileSink::open(path.clone(), 40, 2).unwrap();
        for i in 0..12 {
            sink.write_line(&format!("line-{i:02}-padding")).unwrap();
        }
        drop(sink);
        assert!(path.exists());
        assert!(dir.join("driftpad.log.1").exists());
        assert!(dir.join("driftpad.log.2").exists());
        assert!(!dir.join("driftpad.log.3").exists(), "keep=2 caps backups");
        let active = std::fs::read_to_string(&path).unwrap();
        assert!(
            active.len() <= 40,
            "active file stays within cap: {active:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
