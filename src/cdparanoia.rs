//! Reading audio with cd-paranoia.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;

use crate::cleanup::{Running, Scratch};
use crate::error::{Error, Result};
use crate::frames::{frames_to_hmsf, BYTES_PER_FRAME, FRAMES_PER_SECOND, WORDS_PER_FRAME};
use crate::progress::Progress;
use crate::table::Table;

const PROGRAM: &str = "cd-paranoia";

/// Give up on a read after this many errors from the drive.
const MAX_ERRORS: usize = 100;

/// Lines of `--stderr-progress` look like `##: 0 [read] @ 24696`; the
/// position is in 16-bit words.
static PROGRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^##: .+\s\[(.*)\]\s@\s(\d+)").unwrap());
static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^cdparanoia (.+) release (.+)$").unwrap());

/// Follows what cd-paranoia says it is doing.
struct Monitor {
    start: i64,
    stop: i64,
    /// Frame up to which the drive has read.
    position: i64,
    /// Frame up to which audio was written.
    written: i64,
    /// How many frames were read from the disc, counting repeats.
    reads: i64,
    errors: usize,
}

impl Monitor {
    fn new(start: i64, stop: i64) -> Self {
        Monitor { start, stop, position: start, written: start, reads: 0, errors: 0 }
    }

    fn parse(&mut self, line: &str) {
        if line.starts_with("scsi_read error:") {
            self.errors += 1;
        }
        let Some(m) = PROGRESS.captures(line) else { return };
        let Ok(words) = m[2].parse::<i64>() else { return };
        match &m[1] {
            "read" if words % WORDS_PER_FRAME == 0 => {
                let frame = words / WORDS_PER_FRAME;
                // The position given is where the read ended. If that is
                // further back than last time there's no telling where it
                // began, so it isn't counted.
                if frame > self.position {
                    let end = self.stop + 1;
                    self.reads += frame.min(end) - self.position.min(end);
                }
                self.position = frame;
            }
            "wrote" => self.written = (words + 1) / WORDS_PER_FRAME,
            _ => {}
        }
    }

    fn progress(&self) -> f64 {
        (self.written - self.start + 1) as f64 / (self.stop - self.start + 1) as f64
    }

    /// 1.0 if every frame was read just twice, which is the least
    /// cd-paranoia does, and lower the more often it had to go back.
    fn quality(&self) -> Option<f64> {
        let frames = (self.stop - self.start + 1) as f64;
        (self.reads > 0).then(|| (frames * 2.0 / self.reads as f64).min(1.0))
    }
}

pub struct Reader<'a> {
    pub device: &'a str,
    /// Read offset of the drive, in samples.
    pub offset: i32,
    /// Read into the lead-out for the last samples.
    pub overread: bool,
}

/// How a read went.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub quality: f64,
    /// As a multiple of playing speed.
    pub speed: f64,
}

/// Which part of the disc to read, in cd-paranoia's `track[time]` notation.
fn span(table: &Table, start: i64, stop: i64) -> (usize, String) {
    let mut first = (0, 0);
    let mut last = (0, stop);
    for number in 1..=table.tracks.len() {
        if table.track_start(number) <= start {
            first = (number, start - table.track_start(number));
        }
        if table.track_end(number) <= stop {
            last = (number, stop - table.track_start(number));
        }
    }
    let point = |(track, offset): (usize, i64)| format!("{track}[{}]", frames_to_hmsf(offset));
    (last.0, format!("{}-{}", point(first), point(last)))
}

impl Reader<'_> {
    /// Warn about problems of cd-paranoia itself that may affect this disc.
    pub fn warn_about_limits(&self, table: &Table) {
        if self.offset > 587 {
            warning!(
                "because of a cd-paranoia upstream bug whipsaw may fail to work correctly when using offset \
                 values > 587 (current value: {}) and print warnings like this: 'file size 0 did not match \
                 expected size'. For more details please check the following issues: \
                 https://github.com/whipper-team/whipper/issues/234 and \
                 https://github.com/rocky/libcdio-paranoia/issues/14",
                self.offset
            );
        }
        if table.tracks.len() == 99 {
            warning!(
                "because of a cd-paranoia upstream bug whipsaw may fail to rip the last track of a CD when it \
                 has got 99 of them. For more details please check the following issue: \
                 https://github.com/whipper-team/whipper/issues/302"
            );
        }
    }

    /// Read the frames `start` to `stop`, inclusive, into a WAV file.
    pub fn read(&self, table: &Table, start: i64, stop: i64, output: &Path, what: &str) -> Result<Reading> {
        let mut command = Command::new(PROGRAM);
        command.arg("--stderr-progress").arg(format!("--sample-offset={}", self.offset));
        if self.overread {
            command.arg("--force-overread");
        }
        command.args(["--force-cdrom-device", self.device]).arg(span(table, start, stop).1).arg(output);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        debug!("running {command:?}");

        let _ = std::fs::remove_file(output);
        let begin = Instant::now();
        let mut running = Running::new(command.spawn().map_err(|e| Error::from_spawn(PROGRAM, e))?);
        let mut stderr = BufReader::new(running.child().stderr.take().expect("stderr is piped"));
        let mut monitor = Monitor::new(start, stop);
        let mut progress = Progress::new(what);
        let mut line = Vec::new();
        while stderr.read_until(b'\n', &mut line)? > 0 {
            monitor.parse(&String::from_utf8_lossy(&line));
            line.clear();
            if monitor.errors > MAX_ERRORS {
                return Err(Error::failed(format!("the drive reported more than {MAX_ERRORS} read errors")));
            }
            progress.set(monitor.progress());
        }
        let status = running.wait()?;
        let duration = begin.elapsed().as_secs_f64();
        drop(progress);

        let frames = stop - start + 1;
        let size = std::fs::metadata(output).map_or(0, |m| m.len() as i64);
        let expected = frames * BYTES_PER_FRAME + 44;
        if size != expected {
            return Err(Error::failed(format!("file size {size} did not match expected size {expected}")));
        }
        if !status.success() {
            return Err(Error::failed(format!("cd-paranoia failed: {status}")));
        }
        let quality =
            monitor.quality().ok_or_else(|| Error::failed("cd-paranoia couldn't read any frames"))?;
        Ok(Reading { quality, speed: frames as f64 / FRAMES_PER_SECOND as f64 / duration })
    }
}

pub fn version() -> Result<String> {
    let output = Command::new(PROGRAM).arg("-V").output().map_err(|e| Error::from_spawn(PROGRAM, e))?;
    let text = [output.stderr, output.stdout].concat();
    let text = String::from_utf8_lossy(&text);
    Ok(match VERSION.captures(&text) {
        Some(m) => format!("{} {}", &m[1], &m[2]),
        None => {
            warning!("could not find out the version of cd-paranoia");
            "unknown".to_string()
        }
    })
}

/// What the output of `cd-paranoia -A` says about the drive.
fn parse_analysis(output: &str, success: bool) -> Option<bool> {
    if success {
        Some(output.contains("Drive tests OK with Paranoia."))
    } else if output.contains("WARNING! PARANOIA MAY NOT BE") || output.contains("aborting test.") {
        Some(false)
    } else {
        None
    }
}

/// Test whether cd-paranoia can get around the drive's audio cache. `None`
/// if it couldn't tell, for example because there is no disc.
pub fn analyze(device: &str) -> Result<Option<bool>> {
    // It leaves a log file in the current directory.
    let directory = Scratch::directory()?;
    let mut command = Command::new(PROGRAM);
    command.args(["-A", "-d", device]).current_dir(directory.path()).stdin(Stdio::null());
    let output = command.output().map_err(|e| Error::from_spawn(PROGRAM, e))?;
    Ok(parse_analysis(&String::from_utf8_lossy(&output.stderr), output.status.success()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{Index, Track};

    fn quality(name: &str, start: i64, stop: i64) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let mut monitor = Monitor::new(start, stop);
        let bytes = std::fs::read(path).unwrap();
        String::from_utf8_lossy(&bytes).lines().for_each(|line| monitor.parse(line));
        format!("{:.1} %", monitor.quality().unwrap() * 100.0)
    }

    #[test]
    fn measures_quality() {
        assert_eq!(quality("cdparanoia.progress", 45990, 47719), "99.6 %");
        assert_eq!(quality("cdparanoia.progress.strokes", 0, 0), "100.0 %");
        assert_eq!(quality("cdparanoia.progress.error", 0, 10800), "79.6 %");
        assert_eq!(Monitor::new(0, 10).quality(), None);
    }

    #[test]
    fn names_the_part_to_read() {
        let mut table = Table { leadout: 3000, ..Table::default() };
        for (number, start) in [(1, 100), (2, 1000), (3, 2000)] {
            let mut track = Track::new(number, true);
            track.indexes.insert(1, Index { absolute: Some(start), ..Index::default() });
            table.tracks.push(track);
        }
        assert_eq!(span(&table, 1000, 1999), (2, "2[00:00:00.00]-2[00:00:13.24]".to_string()));
        assert_eq!(span(&table, 2000, 2999).1, "3[00:00:00.00]-3[00:00:13.24]");
        // Audio hidden before track 1 has no track number.
        assert_eq!(span(&table, 0, 99).1, "0[00:00:00.00]-0[00:00:01.24]");
    }

    #[test]
    fn understands_the_drive_analysis() {
        let output = |name: &str| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cdparanoia").join(name);
            String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
        };
        assert_eq!(parse_analysis(&output("PX-L890SA.cdparanoia-A.stderr"), true), Some(true));
        assert_eq!(parse_analysis(&output("MATSHITA.cdparanoia-A.stderr"), true), Some(true));
        assert_eq!(parse_analysis("WARNING! PARANOIA MAY NOT BE TRUSTWORTHY", false), Some(false));
        assert_eq!(parse_analysis("no disc", false), None);
    }

    #[test]
    fn finds_the_version() {
        assert_ne!(version().unwrap(), "unknown");
    }
}
