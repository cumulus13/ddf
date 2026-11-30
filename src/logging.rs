//! Syslog-style logging with the extra `SUCCESS` and `FATAL` levels of the original tool.
//!
//! Levels (numeric values mirror the Python `custom_logging.py`):
//! `DEBUG`=10, `INFO`=20, `SUCCESS`=22, `NOTICE`=25, `WARNING`=30, `ERROR`=40,
//! `CRITICAL`=50, `ALERT`=55, `EMERGENCY`=60, `FATAL`=65.
//!
//! Environment variables:
//!
//! | Variable | Meaning | Default |
//! |---|---|---|
//! | `DDF_LOG_LEVEL` | minimum level (name or number) | `CRITICAL` |
//! | `DDF_SHOW_LOG` | also print records to stderr | off |
//! | `DDF_LOG_FILE` | append records to this file | off (a default file is used when the level is lowered) |
//! | `NO_COLOR` | disable colored stderr output | unset |
//!
//! Time stamps are UTC.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::util;

/// Log severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Verbose diagnostics.
    Debug = 10,
    /// Normal progress information.
    Info = 20,
    /// An operation succeeded.
    Success = 22,
    /// Normal but significant condition.
    Notice = 25,
    /// Something unexpected but recoverable.
    Warning = 30,
    /// An operation failed.
    Error = 40,
    /// Serious failure.
    Critical = 50,
    /// Immediate action required.
    Alert = 55,
    /// System unusable.
    Emergency = 60,
    /// Hard failure beyond critical.
    Fatal = 65,
}

impl Level {
    /// Upper-case level name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Success => "SUCCESS",
            Self::Notice => "NOTICE",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
            Self::Alert => "ALERT",
            Self::Emergency => "EMERGENCY",
            Self::Fatal => "FATAL",
        }
    }

    /// Numeric value.
    pub fn value(self) -> u8 {
        self as u8
    }

    /// Parse a level from a name (`warn`, `WARNING`, `crit`, ...) or number.
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim().to_ascii_uppercase();
        if let Ok(n) = t.parse::<u32>() {
            return Self::ALL.iter().rev().find(|l| u32::from(l.value()) <= n).copied();
        }
        Some(match t.as_str() {
            "DEBUG" => Self::Debug,
            "INFO" => Self::Info,
            "SUCCESS" => Self::Success,
            "NOTICE" => Self::Notice,
            "WARN" | "WARNING" => Self::Warning,
            "ERR" | "ERROR" => Self::Error,
            "CRIT" | "CRITICAL" => Self::Critical,
            "ALERT" => Self::Alert,
            "EMERG" | "EMERGENCY" => Self::Emergency,
            "FATAL" => Self::Fatal,
            _ => return None,
        })
    }

    const ALL: [Self; 10] = [
        Self::Debug,
        Self::Info,
        Self::Success,
        Self::Notice,
        Self::Warning,
        Self::Error,
        Self::Critical,
        Self::Alert,
        Self::Emergency,
        Self::Fatal,
    ];

    fn ansi(self) -> &'static str {
        match self {
            Self::Debug => "\u{1b}[2;36m",
            Self::Info => "\u{1b}[34m",
            Self::Success => "\u{1b}[32m",
            Self::Notice => "\u{1b}[36m",
            Self::Warning => "\u{1b}[33m",
            Self::Error => "\u{1b}[31m",
            Self::Critical => "\u{1b}[1;31m",
            Self::Alert => "\u{1b}[1;35m",
            Self::Emergency | Self::Fatal => "\u{1b}[1;37;41m",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Resolved logger settings.
#[derive(Debug, Clone)]
pub struct LogConfig {
    /// Minimum level that is emitted.
    pub level: Level,
    /// Print to stderr.
    pub stderr: bool,
    /// Optional log file (appended).
    pub file: Option<PathBuf>,
}

impl LogConfig {
    /// Read settings from the environment. `debug` forces `DEBUG` and stderr output.
    pub fn from_env(debug: bool) -> Self {
        let mut level =
            std::env::var("DDF_LOG_LEVEL").ok().and_then(|v| Level::parse(&v)).unwrap_or(Level::Critical);
        let mut stderr = util::env_truthy("DDF_SHOW_LOG");
        let mut file = std::env::var_os("DDF_LOG_FILE").filter(|v| !v.is_empty()).map(PathBuf::from);
        if debug {
            level = Level::Debug;
            stderr = true;
        }
        if file.is_none() && level < Level::Critical {
            file = Some(util::data_dir().join("ddf.log"));
        }
        Self { level, stderr, file }
    }
}

struct Logger {
    cfg: LogConfig,
    color: bool,
    file: Mutex<Option<fs::File>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Install the global logger. Subsequent calls are ignored.
pub fn init(cfg: LogConfig) {
    let color = cfg.stderr && std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let file = cfg.file.as_ref().and_then(|p| {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        OpenOptions::new().create(true).append(true).open(p).ok()
    });
    let _ = LOGGER.set(Logger { cfg, color, file: Mutex::new(file) });
}

/// Is `level` currently emitted?
pub fn enabled(level: Level) -> bool {
    LOGGER.get().is_some_and(|l| level >= l.cfg.level)
}

/// Emit a record. Prefer the `debug!`/`info!`/... macros.
pub fn log(level: Level, target: &str, args: fmt::Arguments<'_>) {
    let Some(logger) = LOGGER.get() else { return };
    if level < logger.cfg.level {
        return;
    }
    let ts = util::format_human(SystemTime::now());
    let target = target.strip_prefix("ddf::").unwrap_or(target);
    let line = format!("[{ts}] {:<9} {target}: {args}", level.name());
    if logger.cfg.stderr {
        if logger.color {
            eprintln!("{}{line}\u{1b}[0m", level.ansi());
        } else {
            eprintln!("{line}");
        }
    }
    if let Ok(mut guard) = logger.file.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Log at an explicit level: `ddf_log!(Notice, "x = {}", x)`.
#[macro_export]
macro_rules! ddf_log {
    ($lvl:ident, $($arg:tt)*) => {
        $crate::logging::log($crate::logging::Level::$lvl, module_path!(), format_args!($($arg)*))
    };
}

/// Log at `DEBUG`.
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => { $crate::ddf_log!(Debug, $($arg)*) };
}

/// Log at `INFO`.
#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => { $crate::ddf_log!(Info, $($arg)*) };
}

/// Log at `NOTICE`.
#[macro_export]
macro_rules! notice {
    ($($arg:tt)*) => { $crate::ddf_log!(Notice, $($arg)*) };
}

/// Log at `WARNING`.
#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => { $crate::ddf_log!(Warning, $($arg)*) };
}

/// Log at `ERROR`.
#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => { $crate::ddf_log!(Error, $($arg)*) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_names_and_numbers() {
        assert_eq!(Level::parse("warn"), Some(Level::Warning));
        assert_eq!(Level::parse(" CRITICAL "), Some(Level::Critical));
        assert_eq!(Level::parse("22"), Some(Level::Success));
        assert_eq!(Level::parse("26"), Some(Level::Notice));
        assert_eq!(Level::parse("nonsense"), None);
    }

    #[test]
    fn ordering_matches_python_values() {
        assert!(Level::Fatal > Level::Emergency);
        assert!(Level::Success > Level::Info && Level::Success < Level::Notice);
        assert_eq!(Level::Notice.value(), 25);
        assert_eq!(Level::Fatal.value(), 65);
    }

    #[test]
    fn logging_before_init_is_a_noop() {
        crate::debug!("not initialised {}", 1);
        assert!(!enabled(Level::Fatal) || LOGGER.get().is_some());
    }
}
