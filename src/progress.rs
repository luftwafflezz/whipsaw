//! A one-line progress display, shown only when stdout is a terminal.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Width of what is on the progress line right now, 0 when there is nothing.
static SHOWN: AtomicUsize = AtomicUsize::new(0);

pub struct Progress {
    description: String,
    percent: Option<u32>,
    enabled: bool,
}

impl Progress {
    pub fn new(description: impl Into<String>) -> Self {
        let mut progress = Progress {
            description: description.into(),
            percent: None,
            enabled: std::io::stdout().is_terminal(),
        };
        progress.set(0.0);
        progress
    }

    /// Show `fraction` (0.0 to 1.0) of the work as done.
    pub fn set(&mut self, fraction: f64) {
        let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u32;
        if !self.enabled || self.percent == Some(percent) {
            return;
        }
        self.percent = Some(percent);
        let line = format!("{} {percent:3} %", self.description);
        let width = line.chars().count();
        let previous = SHOWN.swap(width, Ordering::Relaxed);
        print!("\r{line}{}\r", " ".repeat(previous.saturating_sub(width)));
        let _ = std::io::stdout().flush();
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        clear();
    }
}

/// Blank the progress line so that something else can be printed.
pub fn clear() {
    let width = SHOWN.swap(0, Ordering::Relaxed);
    if width > 0 {
        print!("\r{}\r", " ".repeat(width));
        let _ = std::io::stdout().flush();
    }
}
