//! The layout of a disc: its tracks, their index points, and the disc IDs
//! that follow from them.

use std::collections::BTreeMap;

use base64::Engine;
use sha1::{Digest, Sha1};

use crate::error::{Error, Result};
use crate::frames::{frames_to_msf, FRAMES_PER_SECOND};
use crate::paths::relative_path;

/// CD-Text fields, in the order they are written to cue sheets.
pub const CDTEXT_FIELDS: [&str; 13] = [
    "ARRANGER",
    "COMPOSER",
    "DISCID",
    "GENRE",
    "MESSAGE",
    "ISRC",
    "PERFORMER",
    "SIZE_INFO",
    "SONGWRITER",
    "TITLE",
    "TOC_INFO",
    "TOC_INFO2",
    "UPC_EAN",
];

/// Frames between a track's address on disc and its logical block address.
const LEAD_IN: i64 = 2 * FRAMES_PER_SECOND;

/// An index point of a track. Index 1 is where the track starts, index 0
/// where the pre-gap before it does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    /// Position on the disc, in frames.
    pub absolute: Option<i64>,
    /// File holding the audio from here on, if any.
    pub path: Option<String>,
    /// Position inside `path`, in frames.
    pub relative: Option<i64>,
    /// Goes up every time the audio moves on to another file.
    pub counter: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub number: usize,
    pub audio: bool,
    pub indexes: BTreeMap<u32, Index>,
    pub isrc: Option<String>,
    pub cdtext: BTreeMap<String, String>,
    pub session: Option<u32>,
    pub pre_emphasis: bool,
}

impl Track {
    pub fn new(number: usize, audio: bool) -> Self {
        Track {
            number,
            audio,
            indexes: BTreeMap::new(),
            isrc: None,
            cdtext: BTreeMap::new(),
            session: None,
            pre_emphasis: false,
        }
    }

    /// Absolute position of an index point.
    fn absolute(&self, index: u32) -> Option<i64> {
        self.indexes.get(&index)?.absolute
    }

    /// Length of the pre-gap in frames.
    pub fn pregap(&self) -> i64 {
        match (self.absolute(0), self.absolute(1)) {
            (Some(zero), Some(one)) => one - zero,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub tracks: Vec<Track>,
    /// Where the lead-out starts, in frames.
    pub leadout: i64,
    pub catalog: Option<String>,
    pub cdtext: BTreeMap<String, String>,
}

/// What a CDDB server needs to look up a disc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CddbValues {
    pub offsets: Vec<i64>,
    pub total_seconds: i64,
    pub playable_seconds: i64,
}

impl CddbValues {
    pub fn disc_id(&self) -> String {
        let digits: i64 = self
            .offsets
            .iter()
            .flat_map(|o| (o / FRAMES_PER_SECOND).to_string().into_bytes())
            .map(|digit| i64::from(digit - b'0'))
            .sum();
        let count = self.offsets.len() as i64;
        format!("{:08x}", (digits % 255) << 24 | (self.total_seconds & 0xffff) << 8 | count & 0xff)
    }
}

/// Frames between two sessions of a multi-session disc.
fn session_gap(session: u32) -> i64 {
    if session > 2 {
        6900
    } else {
        11400
    }
}

impl Table {
    /// Whether every track has a known start and the disc a known end.
    pub fn has_toc(&self) -> bool {
        self.leadout != 0 && self.tracks.iter().all(|t| t.absolute(1).is_some())
    }

    /// Start of a track. Only valid on a table that `has_toc()`.
    pub fn track_start(&self, number: usize) -> i64 {
        self.tracks[number - 1].absolute(1).expect("table has a complete TOC")
    }

    /// Last frame of a track; for track 0, of the audio hidden before track 1.
    pub fn track_end(&self, number: usize) -> i64 {
        let Some(next) = self.tracks.get(number) else {
            return self.leadout - 1;
        };
        let mut end = self.track_start(number + 1) - 1;
        if number > 0 {
            let (this, next) = (self.tracks[number - 1].session.unwrap_or(1), next.session.unwrap_or(1));
            if next > this {
                end -= session_gap(next);
            }
        }
        end
    }

    pub fn track_length(&self, number: usize) -> i64 {
        self.track_end(number) - self.track_start(number) + 1
    }

    pub fn audio_tracks(&self) -> usize {
        self.tracks.iter().filter(|t| t.audio).count()
    }

    /// First and last frame of audio hidden before track 1, if there is any.
    pub fn hidden_track(&self) -> Option<(i64, i64)> {
        let first = self.tracks.first()?;
        Some((first.absolute(0)?, first.absolute(1)? - 1))
    }

    pub fn cddb_values(&self) -> CddbValues {
        let start = self.track_start(1) / FRAMES_PER_SECOND;
        let end = (self.track_end(self.tracks.len()) + 1) / FRAMES_PER_SECOND;
        CddbValues {
            offsets: (1..=self.tracks.len()).map(|n| self.track_start(n) + LEAD_IN).collect(),
            total_seconds: end - start,
            playable_seconds: end,
        }
    }

    pub fn cddb_disc_id(&self) -> String {
        self.cddb_values().disc_id()
    }

    /// Length of the audio on the disc, in frames.
    pub fn frame_length(&self) -> i64 {
        let last = self.audio_tracks().max(1);
        self.track_end(last) + 1 - self.track_start(1)
    }

    /// Length of the audio on the disc, in milliseconds.
    pub fn duration(&self) -> i64 {
        self.frame_length() * 1000 / FRAMES_PER_SECOND
    }

    /// First track, last track, lead-out and audio track offsets, as
    /// MusicBrainz counts them: data tracks are left out.
    fn musicbrainz_values(&self) -> Vec<i64> {
        let audio = self.audio_tracks();
        let leadout = match self.tracks.last() {
            Some(last) if !last.audio => self.track_start(last.number) - session_gap(2),
            _ => self.leadout,
        };
        let mut values = vec![1, audio as i64, leadout + LEAD_IN];
        values.extend(self.tracks.iter().filter(|t| t.audio).map(|t| self.track_start(t.number) + LEAD_IN));
        values
    }

    pub fn musicbrainz_disc_id(&self) -> String {
        let values = self.musicbrainz_values();
        let mut hash = Sha1::new();
        hash.update(format!("{:02X}{:02X}", values[0], values[1]));
        for i in 0..100 {
            hash.update(format!("{:08X}", values.get(i + 2).unwrap_or(&0)));
        }
        base64::engine::general_purpose::STANDARD
            .encode(hash.finalize())
            .replace('+', ".")
            .replace('/', "_")
            .replace('=', "-")
    }

    /// Where to look up this disc or add it to MusicBrainz.
    pub fn musicbrainz_submit_url(&self, server: &str) -> String {
        let toc: Vec<String> = self.musicbrainz_values().iter().map(i64::to_string).collect();
        format!(
            "{server}/cdtoc/attach?toc={}&tracks={}&id={}",
            toc.join("+"),
            self.audio_tracks(),
            self.musicbrainz_disc_id()
        )
    }

    /// The two disc IDs AccurateRip uses.
    pub fn accuraterip_ids(&self) -> (String, String) {
        let mut id1 = 0;
        let mut id2 = 0;
        for track in self.tracks.iter().filter(|t| t.audio) {
            let offset = self.track_start(track.number);
            id1 += offset;
            id2 += offset.max(1) * track.number as i64;
        }
        let leadout = self.track_end(self.tracks.len()) + 1;
        id1 += leadout;
        id2 += leadout * (self.audio_tracks() as i64 + 1);
        (format!("{:08x}", id1 & 0xffff_ffff), format!("{:08x}", id2 & 0xffff_ffff))
    }

    /// Path of this disc's entry in the AccurateRip database.
    pub fn accuraterip_path(&self) -> String {
        let (id1, id2) = self.accuraterip_ids();
        format!(
            "{}/{}/{}/dBAR-{:03}-{id1}-{id2}-{}.bin",
            &id1[7..8],
            &id1[6..7],
            &id1[5..6],
            self.audio_tracks(),
            self.cddb_disc_id()
        )
    }

    /// Position, as (track, index), after the given one.
    fn next_index(&self, track: usize, index: u32) -> Option<(usize, u32)> {
        if let Some((&next, _)) = self.tracks[track - 1].indexes.range(index + 1..).next() {
            return Some((track, next));
        }
        self.tracks.get(track).and_then(|t| Some((track + 1, *t.indexes.keys().next()?)))
    }

    /// Record that `length` frames starting at the given index point are now
    /// in the file `path`, or in no file at all.
    pub fn set_file(&mut self, track: usize, index: u32, path: Option<&str>, length: i64, counter: i64) {
        let Some(start) = self.tracks[track - 1].absolute(index) else { return };
        let mut position = Some((track, index));
        while let Some((track, number)) = position {
            let index = self.tracks[track - 1].indexes.get_mut(&number).expect("index exists");
            let Some(absolute) = index.absolute.filter(|&a| a < start + length) else { break };
            index.path = path.map(str::to_string);
            index.relative = Some(absolute - start);
            index.counter = Some(counter);
            position = self.next_index(track, number);
        }
    }

    /// Append the tracks of another session.
    pub fn merge(&mut self, other: &Table, session: u32) {
        let gap = session_gap(session);
        let count = self.tracks.len();
        let counters = self.tracks.last().and_then(|t| t.indexes.values().next_back()?.counter).unwrap_or(0);
        for track in &other.tracks {
            let mut track = track.clone();
            track.number += count;
            track.session = Some(session);
            for index in track.indexes.values_mut() {
                index.absolute = index.absolute.map(|a| a + self.leadout + gap);
                index.counter = index.counter.map(|c| c + counters);
            }
            self.tracks.push(track);
        }
        self.leadout += other.leadout + gap;
    }

    /// Whether every audio index point has a position inside a file.
    pub fn can_cue(&self) -> bool {
        self.has_toc()
            && self
                .tracks
                .iter()
                .filter(|t| t.audio)
                .all(|t| t.indexes.values().all(|i| i.relative.is_some()))
    }

    /// Write the disc as a cue sheet that will be saved at `cue_path`.
    pub fn cue(&self, cue_path: &str) -> Result<String> {
        if !self.can_cue() {
            return Err(Error::failed("the table of contents is incomplete, can't write a cue sheet"));
        }
        let mut lines = Vec::new();
        for key in CDTEXT_FIELDS.iter().filter(|k| !["PERFORMER", "TITLE"].contains(k)) {
            if let Some(value) = self.cdtext.get(*key) {
                lines.push(format!("    {key} {value}"));
            }
        }
        lines.push(format!("REM DISCID {}", self.cddb_disc_id().to_uppercase()));
        lines.push(format!("REM COMMENT \"whipsaw {}\"", crate::VERSION));
        if let Some(catalog) = &self.catalog {
            lines.push(format!("CATALOG {catalog}"));
        }
        for key in ["PERFORMER", "TITLE"] {
            if let Some(value) = self.cdtext.get(key) {
                lines.push(format!("{key} \"{value}\""));
            }
        }

        let file_line = |path: &str| format!("FILE \"{}\" WAVE", relative_path(path, cue_path));
        // The sheet has to name a file before its first track. The pre-gap of
        // track 1 may be silence that isn't in any file.
        let first = self
            .tracks
            .iter()
            .filter(|t| t.audio)
            .flat_map(|t| t.indexes.values())
            .find(|i| i.path.is_some())
            .ok_or_else(|| Error::failed("no track has a file, can't write a cue sheet"))?;
        lines.push(file_line(first.path.as_deref().unwrap_or_default()));
        let mut counter = first.counter;

        for (i, track) in self.tracks.iter().enumerate().filter(|(_, t)| t.audio) {
            let mut wrote_track = false;
            for (&number, index) in &track.indexes {
                if index.counter > counter {
                    if let Some(path) = &index.path {
                        lines.push(file_line(path));
                    }
                    counter = index.counter;
                }
                if !wrote_track {
                    wrote_track = true;
                    lines.push(format!("  TRACK {:02} AUDIO", i + 1));
                    for key in CDTEXT_FIELDS {
                        if let Some(value) = track.cdtext.get(key) {
                            lines.push(format!("    {key} \"{value}\""));
                        }
                    }
                    if let Some(isrc) = &track.isrc {
                        lines.push(format!("    ISRC {isrc}"));
                    }
                    if track.pre_emphasis {
                        lines.push("    FLAGS PRE".to_string());
                    }
                    if number == 0 && i == 0 && index.path.is_none() {
                        lines.push(format!("    PREGAP {}", frames_to_msf(track.pregap())));
                        continue;
                    }
                }
                let position = frames_to_msf(index.relative.unwrap_or(0));
                lines.push(format!("    INDEX {number:02} {position}"));
            }
        }
        lines.push(String::new());
        Ok(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(offsets: &[i64], leadout: i64) -> Table {
        let mut table = Table { leadout, ..Table::default() };
        for (i, &offset) in offsets.iter().enumerate() {
            let mut track = Track::new(i + 1, true);
            track.indexes.insert(1, Index { absolute: Some(offset), ..Index::default() });
            table.tracks.push(track);
        }
        table
    }

    fn ladyhawke() -> Table {
        let mut table = table(
            &[0, 15537, 31691, 50866, 66466, 81202, 99409, 115920, 133093, 149847, 161560, 177682, 207106],
            210385,
        );
        table.tracks[12].audio = false;
        table
    }

    #[test]
    fn computes_disc_ids() {
        let table = ladyhawke();
        assert_eq!(table.cddb_disc_id(), "c60af50d");
        assert_eq!(table.musicbrainz_disc_id(), "KnpGsLhvH.lPrNc1PBL21lb9Bg4-");
        assert_eq!(
            table.musicbrainz_submit_url("http://musicbrainz.org"),
            "http://musicbrainz.org/cdtoc/attach?toc=1+12+195856+150+15687+31841+51016+66616+81352+99559+\
             116070+133243+149997+161710+177832&tracks=12&id=KnpGsLhvH.lPrNc1PBL21lb9Bg4-"
        );
        assert_eq!(table.accuraterip_ids(), ("0013bd5a".to_string(), "00b8d489".to_string()));
        assert_eq!(table.accuraterip_path(), "a/5/d/dBAR-012-0013bd5a-00b8d489-c60af50d.bin");
        assert_eq!(table.duration(), 2761413);

        let table = super::tests::table(&[0, 15213, 32164, 46442, 63264, 80339], 95312);
        assert_eq!(table.musicbrainz_disc_id(), "49HHV7Eb8UKF3aQiNmu1GR8vKTY-");
    }

    #[test]
    fn a_toc_needs_a_leadout() {
        assert!(!table(&[0, 100], 0).has_toc());
        assert!(table(&[0, 100], 200).has_toc());
    }

    #[test]
    fn measures_pregaps() {
        let mut table = table(&[0, 15537], 20000);
        table.tracks[1].indexes.insert(0, Index { absolute: Some(15337), ..Index::default() });
        assert_eq!(table.tracks[0].pregap(), 0);
        assert_eq!(table.tracks[1].pregap(), 200);
    }

    #[test]
    fn writes_cue_sheets() {
        let index = |path: &str, absolute, relative, counter| Index {
            absolute: Some(absolute),
            path: Some(path.into()),
            relative: Some(relative),
            counter: Some(counter),
        };
        let mut table = Table { leadout: 3000, ..Table::default() };
        table.tracks = vec![Track::new(1, true), Track::new(2, true)];
        table.tracks[0].indexes.insert(1, index("track01.wav", 0, 0, 1));
        table.tracks[1].indexes.insert(0, index("track01.wav", 1000, 1000, 1));
        table.tracks[1].indexes.insert(1, index("track02.wav", 2000, 0, 2));
        assert_eq!(
            table.cue("").unwrap(),
            format!(
                "REM DISCID 0C002802\nREM COMMENT \"whipsaw {}\"\nFILE \"track01.wav\" WAVE\n  TRACK 01 AUDIO\n    \
                 INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 00 00:13:25\nFILE \"track02.wav\" WAVE\n    \
                 INDEX 01 00:00:00\n",
                crate::VERSION
            )
        );
    }

    #[test]
    fn later_index_points_move_with_their_track() {
        let mut table = table(&[0, 1000], 2000);
        table.tracks[1].indexes.insert(2, Index { absolute: Some(1300), ..Index::default() });
        table.set_file(1, 1, Some("1.flac"), 1000, 1);
        table.set_file(2, 1, Some("2.flac"), 1000, 2);
        let index = &table.tracks[1].indexes[&2];
        assert_eq!((index.path.as_deref(), index.relative), (Some("2.flac"), Some(300)));
    }
}
