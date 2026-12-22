//! Diagnostics, configured by the `WHIPSAW_*` environment variables.
//!
//! Lines look like `WARNING:whipsaw.rip:message`. `WHIPSAW_DEBUG` sets the
//! level (default `INFO`), `WHIPSAW_LOGFILE` sends everything to a file
//! instead of stderr, and `WHIPSAW_COLOR_LOG` turns on colors.

use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
    Critical,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warning => "WARNING",
            Level::Error => "ERROR",
            Level::Critical => "CRITICAL",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Level::Debug => "32",
            Level::Info => "0",
            Level::Warning => "33",
            Level::Error => "31",
            Level::Critical => "1;31",
        }
    }

    pub fn parse(name: &str) -> Option<Level> {
        match name.to_uppercase().as_str() {
            "DEBUG" => Some(Level::Debug),
            "INFO" => Some(Level::Info),
            "WARNING" | "WARN" => Some(Level::Warning),
            "ERROR" => Some(Level::Error),
            "CRITICAL" | "FATAL" => Some(Level::Critical),
            _ => None,
        }
    }
}

struct Logger {
    level: Level,
    file: Option<Mutex<File>>,
    color: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Set up logging from the environment. Problems are returned as a message.
pub fn init() -> Result<(), String> {
    let level = match std::env::var("WHIPSAW_DEBUG") {
        Ok(name) => Level::parse(&name).ok_or_else(|| {
            format!("WHIPSAW_DEBUG: unknown level '{name}' (use DEBUG, INFO, WARNING, ERROR or CRITICAL)")
        })?,
        Err(_) => Level::Info,
    };
    let file = match std::env::var_os("WHIPSAW_LOGFILE") {
        Some(path) => {
            Some(Mutex::new(File::create(&path).map_err(|e| format!("WHIPSAW_LOGFILE: {path:?}: {e}"))?))
        }
        None => None,
    };
    let color = std::env::var_os("WHIPSAW_COLOR_LOG").is_some() && file.is_none();
    let _ = LOGGER.set(Logger { level, file, color });
    Ok(())
}

pub fn log(level: Level, module: &str, message: std::fmt::Arguments<'_>) {
    let default = Logger { level: Level::Info, file: None, color: false };
    let logger = LOGGER.get().unwrap_or(&default);
    if level < logger.level {
        return;
    }
    let line = format!("{}:{}:{}", level.name(), module.replace("::", "."), message);
    match &logger.file {
        Some(file) => {
            if let Ok(mut file) = file.lock() {
                let _ = writeln!(file, "{line}");
            }
        }
        None => {
            crate::progress::clear();
            if logger.color {
                eprintln!("\x1b[{}m{line}\x1b[0m", level.color());
            } else {
                eprintln!("{line}");
            }
        }
    }
}

macro_rules! debug {
    ($($arg:tt)*) => { $crate::logging::log($crate::logging::Level::Debug, module_path!(), format_args!($($arg)*)) };
}
macro_rules! info {
    ($($arg:tt)*) => { $crate::logging::log($crate::logging::Level::Info, module_path!(), format_args!($($arg)*)) };
}
macro_rules! warning {
    ($($arg:tt)*) => { $crate::logging::log($crate::logging::Level::Warning, module_path!(), format_args!($($arg)*)) };
}
macro_rules! error {
    ($($arg:tt)*) => { $crate::logging::log($crate::logging::Level::Error, module_path!(), format_args!($($arg)*)) };
}
macro_rules! critical {
    ($($arg:tt)*) => { $crate::logging::log($crate::logging::Level::Critical, module_path!(), format_args!($($arg)*)) };
}
