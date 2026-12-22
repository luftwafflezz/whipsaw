//! Parser for the TOC files cdrdao writes.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::error::{Error, Result};
use crate::frames::msf_to_frames;
use crate::table::{Index, Table, Track, CDTEXT_FIELDS};

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("valid regex"));
    };
}

regex!(CDTEXT, r#"(\w+)\s+"((?:\\\\|\\"|[^"])+?)""#);
regex!(ESCAPE, r#"\\(?:([0-7]{3})|(["\\]))"#);
regex!(CATALOG, r#"^CATALOG "(\d+)"$"#);
regex!(ISRC, r#"^ISRC "(\w+)"$"#);
regex!(TRACK, r"^TRACK\s(.+)$");
regex!(SILENCE, r"^SILENCE\s(.*)$");
regex!(ZERO, r"^ZERO\s(?:.+\s)?(\S+)$");
regex!(FILE, r#"^(?:AUDIO)?FILE\s+"(.*)"\s+(.+)\s(.+)$"#);
regex!(DATAFILE, r#"^DATAFILE\s+"(.*)"\s+(\S+)"#);
regex!(START, r"^START\s(.*)$");
regex!(INDEX, r"^INDEX\s(.+)$");

/// Undo the escaping cdrdao applies to CD-Text: octal bytes (Latin-1),
/// quotes and backslashes.
fn unescape(text: &str) -> String {
    ESCAPE
        .replace_all(text, |captures: &regex::Captures<'_>| match captures.get(1) {
            Some(octal) => {
                let code = u32::from_str_radix(octal.as_str(), 8).unwrap_or(0);
                char::from_u32(code).unwrap_or('\u{fffd}').to_string()
            }
            None => captures[2].to_string(),
        })
        .into_owned()
}

/// A stretch of the disc and the file its audio is in, if any.
struct Source {
    counter: i64,
    start: i64,
    path: Option<String>,
}

#[derive(Default)]
struct Sources(Vec<Source>);

impl Sources {
    fn append(&mut self, counter: i64, start: i64, path: Option<&str>) {
        self.0.push(Source { counter, start, path: path.map(str::to_string) });
    }

    /// Describe the absolute position `offset` in terms of its file.
    fn index(&self, offset: i64) -> Index {
        let after = self.0.iter().position(|s| offset < s.start).unwrap_or(self.0.len());
        let Some(source) = self.0.get(after.saturating_sub(1)) else {
            return Index { absolute: Some(offset), path: None, relative: Some(offset), counter: Some(0) };
        };
        let start = self.0.iter().find(|s| s.counter == source.counter).map_or(0, |s| s.start);
        Index {
            absolute: Some(offset),
            path: source.path.clone(),
            relative: Some(offset - start),
            counter: Some(source.counter),
        }
    }
}

/// Read and parse a TOC file.
pub fn read(path: &Path) -> Result<Table> {
    let bytes = std::fs::read(path).map_err(|e| Error::failed(format!("{}: {e}", path.display())))?;
    // cdrdao before 1.2.5 writes CD-Text as Latin-1.
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|e| e.into_bytes().iter().map(|&byte| char::from(byte)).collect());
    parse(&text)
}

pub fn parse(text: &str) -> Result<Table> {
    let mut table = Table::default();
    let mut sources = Sources::default();
    let mut current_file: Option<String> = None;
    let mut counter = 0;
    // Start of the current track, its length so far and its pre-gap.
    let mut track_start = 0;
    let mut length = 0;
    let mut pregap = 0;
    let mut index_number = 1;

    for (number, line) in text.lines().enumerate() {
        let line = line.trim_end();
        let frames = |text: &str| {
            msf_to_frames(text)
                .ok_or_else(|| Error::failed(format!("TOC line {}: bad time '{text}'", number + 1)))
        };

        if let Some(m) = CDTEXT.captures(line) {
            let key = &m[1];
            if CDTEXT_FIELDS.contains(&key) {
                match table.tracks.last_mut() {
                    None => {
                        table.cdtext.insert(key.to_string(), unescape(&m[2]));
                    }
                    // The first ISRC of a track is its ISRC, see below. A
                    // second one comes from the CD-Text block.
                    Some(track) if key != "ISRC" || track.isrc.is_some() => {
                        track.cdtext.insert(key.to_string(), unescape(&m[2]));
                    }
                    Some(_) => {}
                }
            }
        }

        if let Some(m) = CATALOG.captures(line) {
            table.catalog = Some(m[1].to_string());
        } else if let Some(m) = TRACK.captures(line) {
            if let Some(track) = table.tracks.last_mut() {
                track.indexes.insert(1, sources.index(track_start + pregap));
            }
            track_start += length;
            length = 0;
            pregap = 0;
            index_number = 1;
            table.tracks.push(Track::new(table.tracks.len() + 1, &m[1] == "AUDIO"));
        } else if line == "PRE_EMPHASIS" {
            if let Some(track) = table.tracks.last_mut() {
                track.pre_emphasis = true;
            }
        } else if let Some(m) = ISRC.captures(line) {
            if let Some(track) = table.tracks.last_mut() {
                track.isrc = Some(m[1].to_string());
            }
        } else if let Some(m) = SILENCE.captures(line).or_else(|| ZERO.captures(line)) {
            sources.append(counter, track_start + length, None);
            if current_file.take().is_some() {
                counter += 1;
            }
            length += frames(&m[1])?;
        } else if let Some((path, size)) = FILE
            .captures(line)
            .map(|m| (m[1].to_string(), m[3].to_string()))
            .or_else(|| DATAFILE.captures(line).map(|m| (m[1].to_string(), m[2].to_string())))
        {
            if current_file.as_deref() != Some(&path) {
                counter += 1;
            }
            sources.append(counter, track_start + length, Some(&path));
            current_file = Some(path);
            length += frames(&size)?;
        } else if let Some(m) = START.captures(line) {
            let Some(track) = table.tracks.last_mut() else { continue };
            pregap = frames(&m[1])?;
            track.indexes.insert(0, sources.index(track_start));
        } else if let Some(m) = INDEX.captures(line) {
            let Some(track) = table.tracks.last_mut() else { continue };
            index_number += 1;
            track.indexes.insert(index_number, sources.index(track_start + frames(&m[1])?));
        }
    }

    if let Some(track) = table.tracks.last_mut() {
        track.indexes.insert(1, sources.index(track_start + pregap));
    }
    table.leadout = track_start + length;
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Table {
        read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
    }

    fn assert_cue(table: &Table, name: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let expected = Regex::new("REM COMMENT \"whipsaw.*")
            .unwrap()
            .replace(&std::fs::read_to_string(path).unwrap(), |_: &regex::Captures<'_>| {
                format!("REM COMMENT \"whipsaw {}\"", crate::VERSION)
            })
            .into_owned();
        assert_eq!(table.cue("").unwrap(), expected);
    }

    fn index(table: &Table, track: usize, index: u32) -> (i64, i64, i64, Option<&str>) {
        let index = &table.tracks[track - 1].indexes[&index];
        (index.absolute.unwrap(), index.relative.unwrap(), index.counter.unwrap(), index.path.as_deref())
    }

    #[test]
    fn cure() {
        let mut table = fixture("cure.toc");
        assert_eq!(table.tracks.len(), 13);
        assert_eq!(index(&table, 2, 0), (28245, 28245, 1, Some("data.wav")));
        assert_eq!(index(&table, 2, 1), (28324, 28324, 1, Some("data.wav")));
        assert_cue(&table, "cure.cue");
        assert_eq!(table.accuraterip_path(), "3/c/4/dBAR-013-0019d4c3-00fe8924-b90c650d.bin");

        table.set_file(1, 1, Some("track01.wav"), 28324, 1);
        assert_eq!(index(&table, 1, 1), (0, 0, 1, Some("track01.wav")));
        assert_eq!(index(&table, 2, 0), (28245, 28245, 1, Some("track01.wav")));
        assert_eq!(index(&table, 2, 1), (28324, 28324, 1, Some("data.wav")));
    }

    #[test]
    fn bloc_has_a_hidden_track() {
        let table = fixture("bloc.toc");
        assert_eq!(index(&table, 1, 0), (0, 0, 0, None));
        assert_eq!(index(&table, 1, 1), (15220, 0, 1, Some("data.wav")));
        assert_eq!(index(&table, 5, 0), (84070, 68850, 1, Some("data.wav")));
        assert_eq!(index(&table, 5, 1), (84142, 68922, 1, Some("data.wav")));
        assert_eq!(table.hidden_track(), Some((0, 15219)));
        assert_cue(&table, "bloc.cue");
        assert_eq!(table.cddb_disc_id(), "ad0be00d");
        assert_eq!(table.accuraterip_path(), "e/d/2/dBAR-013-001af2de-0105994e-ad0be00d.bin");
    }

    #[test]
    fn breeders_has_cdtext() {
        let table = fixture("breeders.toc");
        assert_eq!(table.cdtext["PERFORMER"], "THE BREEDERS");
        assert_eq!(table.cdtext["TITLE"], "MOUNTAIN BATTLES");
        assert_eq!(table.tracks[0].cdtext["TITLE"], "OVERGLAZED");
        assert!(!table.tracks[0].cdtext.contains_key("PERFORMER"));
        assert_cue(&table, "breeders.cue");
    }

    #[test]
    fn cdtext_encodings() {
        for name in ["diorama_noutf8.toc", "diorama_utf8.toc"] {
            let table = fixture(name);
            assert_eq!(table.cdtext["PERFORMER"], "MØL");
            assert_eq!(table.tracks[0].cdtext["TITLE"], "Fraktur");
            assert_cue(&table, "diorama.cue");
        }
        assert_eq!(fixture("jose.toc").tracks[0].cdtext["PERFORMER"], "José González");
        assert_eq!(unescape(r#"a \"b\" \\ \351"#), "a \"b\" \\ é");
    }

    #[test]
    fn ladyhawke_ends_with_a_data_track() {
        let table = fixture("ladyhawke.toc");
        assert!(!table.tracks[12].audio);
        assert_eq!(table.cddb_disc_id(), "c60af50d");
        assert_eq!(table.musicbrainz_disc_id(), "KnpGsLhvH.lPrNc1PBL21lb9Bg4-");
        assert_eq!(table.duration(), 2761413);
        assert_eq!(table.cue("").unwrap().lines().next(), Some("REM DISCID C60AF50D"));
    }

    #[test]
    fn capital_has_two_sessions() {
        let (audio, data) = (fixture("capital.1.toc"), fixture("capital.2.toc"));
        let mut table = audio.clone();
        table.merge(&data, 2);
        assert_eq!(table.cddb_disc_id(), "b910140c");
        assert_eq!(table.musicbrainz_disc_id(), "MAj3xXf6QMy7G.BIFOyHyq4MySE-");
        assert_eq!(table.frame_length(), 173530);
        assert_eq!(table.duration(), 2313733);

        let mut table = data;
        table.merge(&audio, 2);
        assert_eq!(table.musicbrainz_disc_id(), "QTYYFFAgNK4Np2EHjfPTBavqtw8-");
    }

    #[test]
    fn fast_tocs() {
        assert_eq!(fixture("totbl.fast.toc").cddb_disc_id(), "810b7b0b");
        assert_eq!(fixture("gentlemen.fast.toc").cddb_disc_id(), "810b7b0b");
    }

    #[test]
    fn strokes_has_a_one_frame_pregap() {
        let table = fixture("strokes-someday.toc");
        assert_eq!(index(&table, 1, 0), (0, 0, 0, None));
        assert_eq!(index(&table, 1, 1), (1, 0, 1, Some("data.wav")));
        assert!(table.cue("").unwrap().contains("\n    PREGAP 00:00:01\n    INDEX 01 00:00:00\n"));
    }

    #[test]
    fn surferrosa_has_a_second_index() {
        let table = fixture("surferrosa.toc");
        assert_eq!(table.tracks.len(), 21);
        assert_eq!(index(&table, 1, 0), (0, 0, 0, None));
        assert_eq!(index(&table, 1, 1), (32, 0, 1, Some("data.wav")));
        assert_eq!(index(&table, 11, 1), (111257, 111225, 1, Some("data.wav")));
        assert_eq!(index(&table, 11, 2), (111257 + 3370, 111225 + 3370, 1, Some("data.wav")));
    }

    #[test]
    fn rejects_bad_times() {
        assert!(parse("CD_DA\nTRACK AUDIO\nFILE \"a.wav\" 0 banana\n").is_err());
    }
}
