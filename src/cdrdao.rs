//! Reading the layout of a disc with cdrdao.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;

use crate::cleanup::{Running, Scratch};
use crate::error::{Error, Result};
use crate::progress::Progress;
use crate::table::Table;
use crate::toc;

const PROGRAM: &str = "cdrdao";

static TRACK_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s?(\d+)\s+(?:AUDIO|MODE\S*)\s").unwrap());
static ANALYZING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Analyzing track (\d+)").unwrap());
static CRC_ERRORS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Found (\d+) Q sub-channels with CRC errors").unwrap());
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^Cdrdao version (\S+)").unwrap());

const EMPHASIS_WARNING: &str = "Pre-emphasis flag of track differs from TOC - toc file contains TOC setting.";

/// Follows what cdrdao says it is doing.
#[derive(Default)]
struct Monitor {
    tracks: usize,
    current: usize,
}

impl Monitor {
    fn parse(&mut self, line: &str) {
        if let Some(m) = ANALYZING.captures(line) {
            self.current = m[1].parse().unwrap_or(0);
        } else if let Some(m) = TRACK_LINE.captures(line) {
            self.tracks = m[1].parse().unwrap_or(0);
        } else if let Some(m) = CRC_ERRORS.captures(line) {
            crate::progress::clear();
            println!("Track {} finished, found {} Q sub-channels with CRC errors", self.current, &m[1]);
        } else if line.contains(EMPHASIS_WARNING) {
            warning!("{EMPHASIS_WARNING}");
        }
    }

    fn progress(&self) -> f64 {
        // The track is only just being started on.
        self.current.saturating_sub(1) as f64 / self.tracks.max(1) as f64
    }
}

/// A disc's layout and the file cdrdao described it with.
pub struct Toc {
    pub table: Table,
    pub file: Vec<u8>,
}

/// Read the disc's layout. A `fast` read only looks at the table of contents
/// and doesn't find pre-gaps, ISRCs and CD-Text.
pub fn read_toc(device: &str, fast: bool) -> Result<Toc> {
    let directory = Scratch::directory()?;
    let path = directory.path().join("disc.toc");
    let mut command = Command::new(PROGRAM);
    command.arg("read-toc");
    if fast {
        command.arg("--fast-toc");
    }
    command.args(["--device", device]).arg(&path);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    debug!("running {command:?}");

    let mut running = Running::new(command.spawn().map_err(|e| Error::from_spawn(PROGRAM, e))?);
    let mut stderr = BufReader::new(running.child().stderr.take().expect("stderr is piped"));
    let mut progress = Progress::new(if fast { "Reading TOC" } else { "Reading table" });
    let mut monitor = Monitor::default();
    let mut last_words = String::new();
    let mut line = Vec::new();
    while stderr.read_until(b'\n', &mut line)? > 0 {
        let text = String::from_utf8_lossy(&line).trim_end().to_string();
        line.clear();
        monitor.parse(&text);
        progress.set(monitor.progress());
        if !text.is_empty() {
            last_words = text;
        }
    }
    let status = running.wait()?;
    drop(progress);
    if !status.success() {
        return Err(Error::failed(format!("cdrdao couldn't read the table of contents: {last_words}")));
    }
    let table = toc::read(&path)?;
    if !table.has_toc() || table.tracks.is_empty() {
        return Err(Error::failed("cdrdao found an incomplete table of contents"));
    }
    Ok(Toc { table, file: std::fs::read(&path)? })
}

/// Whether the disc is a recordable one.
pub fn is_cdr(device: &str) -> Result<bool> {
    let output = Command::new(PROGRAM)
        .args(["disk-info", "-v1", "--device", device])
        .output()
        .map_err(|e| Error::from_spawn(PROGRAM, e))?;
    Ok(!String::from_utf8_lossy(&output.stdout).contains("CD-R medium          : n/a"))
}

pub fn version() -> Result<String> {
    let output = Command::new(PROGRAM).output().map_err(|e| Error::from_spawn(PROGRAM, e))?;
    Ok(match VERSION.captures(&String::from_utf8_lossy(&output.stderr)) {
        Some(m) => m[1].to_string(),
        None => {
            warning!("could not find out the version of cdrdao");
            "unknown".to_string()
        }
    })
}

/// Versions before 1.2.3rc2 get the length of pre-gaps wrong.
pub fn has_pregap_bug(version: &str) -> bool {
    let (numbers, candidate) = match version.find(|c: char| c != '.' && !c.is_ascii_digit()) {
        Some(end) => version.split_at(end),
        None => (version, ""),
    };
    let numbers: Vec<u32> = numbers.split('.').filter_map(|n| n.parse().ok()).collect();
    if numbers.is_empty() {
        return false;
    }
    match numbers.as_slice().cmp(&[1, 2, 3]) {
        std::cmp::Ordering::Equal => matches!(candidate, "rc1" | "pre1" | "pre2" | "pre3" | "pre4"),
        order => order.is_lt(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_progress() {
        let mut monitor = Monitor::default();
        let output = include_bytes!("../tests/fixtures/cdrdao.readtoc.progress");
        let mut last = 0.0;
        for line in String::from_utf8_lossy(output).lines() {
            monitor.parse(line);
            assert!(monitor.progress() >= last && monitor.progress() < 1.0);
            last = monitor.progress();
        }
        assert_eq!((monitor.current, monitor.tracks), (11, 11));
    }

    #[test]
    fn knows_versions() {
        assert!(!has_pregap_bug(&version().unwrap()));
        for (version, buggy) in [
            ("1.2.2", true),
            ("1.2.3rc1", true),
            ("1.2.3rc2", false),
            ("1.2.3", false),
            ("1.2", true),
            ("1.2.6", false),
            ("unknown", false),
        ] {
            assert_eq!(has_pregap_bug(version), buggy, "{version}");
        }
    }
}
