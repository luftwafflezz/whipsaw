//! Parser for cue sheets.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::error::{Error, Result};
use crate::frames::msf_to_frames;
use crate::table::{Index, Track};

static FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*FILE\s+"(.*)"\s+\w+$"#).unwrap());
static TRACK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*TRACK\s+(\d\d)\s+(.+)$").unwrap());
static INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*INDEX\s+(\d\d)\s+(\d+:\d\d:\d\d)$").unwrap());
static PREGAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*PREGAP\s+(\d+:\d\d:\d\d)$").unwrap());

/// The tracks of a cue sheet. Positions are relative to the files it names.
#[derive(Debug, Default)]
pub struct Cue {
    pub tracks: Vec<Track>,
    /// Silence before track 1 that isn't in any file, in frames.
    pub pregap: i64,
}

pub fn read(path: &Path) -> Result<Cue> {
    let bytes = std::fs::read(path).map_err(|e| Error::refused(format!("{}: {e}", path.display())))?;
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|e| e.into_bytes().iter().map(|&byte| char::from(byte)).collect());
    parse(&text).map_err(|e| Error::refused(format!("{}: {e}", path.display())))
}

pub fn parse(text: &str) -> Result<Cue> {
    let mut cue = Cue::default();
    let mut file: Option<String> = None;
    let mut counter = 0;
    for (number, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim_end();
        let misplaced = |what: &str| Error::refused(format!("line {}: {what}", number + 1));
        if let Some(m) = FILE.captures(line) {
            counter += 1;
            file = Some(m[1].to_string());
        } else if let Some(m) = TRACK.captures(line) {
            if file.is_none() {
                return Err(misplaced("TRACK without preceding FILE"));
            }
            cue.tracks.push(Track::new(m[1].parse().unwrap_or(0), &m[2] == "AUDIO"));
        } else if let Some(m) = INDEX.captures(line) {
            let track = cue.tracks.last_mut().ok_or_else(|| misplaced("INDEX without preceding TRACK"))?;
            let index = Index {
                absolute: None,
                path: file.clone(),
                relative: msf_to_frames(&m[2]),
                counter: Some(counter),
            };
            track.indexes.insert(m[1].parse().unwrap_or(0), index);
        } else if let Some(m) = PREGAP.captures(line) {
            if cue.tracks.len() == 1 {
                cue.pregap = msf_to_frames(&m[1]).unwrap_or(0);
            }
        }
    }
    if cue.tracks.is_empty() {
        return Err(Error::refused("no tracks found in the cue sheet"));
    }
    if let Some(track) = cue.tracks.iter().find(|t| t.audio && !t.indexes.contains_key(&1)) {
        return Err(Error::refused(format!("track {} has no INDEX 01", track.number)));
    }
    Ok(cue)
}

impl Cue {
    /// Length of a track in frames, when the next one starts in the same file.
    pub fn track_length(&self, position: usize) -> Option<i64> {
        let start = |track: &Track| track.indexes.get(&1).or(track.indexes.values().next()).cloned();
        let this = start(&self.tracks[position])?;
        let next = start(self.tracks.get(position + 1)?)?;
        (this.counter == next.counter).then(|| Some(next.relative? - this.relative?))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Cue {
        read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
    }

    #[test]
    fn single_file() {
        let cue = fixture("kings-single.cue");
        assert_eq!(cue.tracks.len(), 11);
        assert_eq!(cue.track_length(0), Some(17811));
        assert_eq!(cue.track_length(10), None);
    }

    #[test]
    fn separate_files() {
        let cue = fixture("kings-separate.cue");
        assert_eq!(cue.tracks.len(), 11);
        assert_eq!(cue.track_length(0), None);
        assert_eq!(cue.track_length(10), None);
        assert_eq!(fixture("kanye.cue").tracks.len(), 13);
    }

    #[test]
    fn reads_the_silent_pregap() {
        assert_eq!(
            parse("FILE \"a.wav\" WAVE\n  TRACK 01 AUDIO\n    PREGAP 00:00:32\n    INDEX 01 00:00:00\n")
                .unwrap()
                .pregap,
            32
        );
    }

    #[test]
    fn rejects_sheets_without_tracks() {
        assert!(parse("").is_err());
        assert!(parse("  TRACK 01 AUDIO\n").is_err());
        assert!(parse("FILE \"a.wav\" WAVE\n  TRACK 01 AUDIO\n").is_err());
    }
}
